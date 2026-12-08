use asset_serialize::{
    adr::{Adr, AdrData, CollisionData},
    cdt::Cdt,
    gcnk::Gcnk,
};
use clap::{Parser, ValueEnum};
use glam::{EulerRot, Quat, Vec3A};
use indexmap::IndexMap;
use kiddo::{SquaredEuclidean, float::kdtree::KdTree};
use oxide_bvh::{Bvh, BvhInstance, BvhTemplate, write_bvh};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    fmt::{Display, Write},
    fs::File,
    iter,
    num::NonZero,
    path::PathBuf,
};
use tokio::fs;

use crate::asset_cache::AssetCache;

mod asset_cache;

#[derive(ValueEnum, Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// Parses collision data from a .adr file
    Adr,
    /// Parses collision data from a .gzne file
    #[default]
    Gzne,
}

impl Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Mode::Adr => write!(f, "adr"),
            Mode::Gzne => write!(f, "gzne"),
        }
    }
}

/// Contains program arguments parsed from the command line
#[derive(Parser)]
#[clap(author, version, about)]
struct Cli {
    /// Path to assets directory
    #[arg(short, long, value_name = "DIR")]
    path: PathBuf,

    /// Type of asset to read
    #[arg(short, long, value_name = "MODE", default_value_t)]
    mode: Mode,

    /// Name of the asset (without the extension)
    #[arg(short, long, value_name = "ASSET")]
    asset: String,

    /// Radius in which to merge vertices
    #[arg(short = 'r', long, value_name = "RADIUS")]
    merge_radius: f32,

    /// Path to output file. If unspecified, prints to stdout
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Path to bounding volume hierarchy output file (gzipped). If unspecified, does not construct BVH
    #[arg(long, value_name = "BVH_FILE")]
    bvh: Option<PathBuf>,

    /// Collision types (the base type in a CDT's header) to leave out of the output. Repeat for multiple types
    #[arg(long, value_name = "TYPE")]
    exclude_collision_type: Vec<u32>,
}

type VertexKdTree = KdTree<f32, usize, 3, 16384, u32>;

fn vertex_index(
    local_to_global_indices: &[usize],
    triangle_vertex_indices: &[u16],
    index_in_triangle: usize,
) -> usize {
    let chunk_vertex_index: usize = triangle_vertex_indices[index_in_triangle].into();
    let index = local_to_global_indices[chunk_vertex_index];
    index.checked_add(1).expect("Index outside usize")
}

fn add_vertices(
    local_vertices: impl Iterator<Item = [f32; 3]>,
    global_vertices: &mut Vec<[f32; 3]>,
    vertex_kd_tree: &mut VertexKdTree,
    merge_radius: f32,
) -> Vec<usize> {
    let mut local_to_global_indices = Vec::with_capacity(local_vertices.size_hint().0);

    for vertex in local_vertices {
        // Stitch vertices that are duplicated between chunks
        let duplicate = vertex_kd_tree.nearest_n_within::<SquaredEuclidean>(
            &vertex,
            merge_radius,
            NonZero::new(1).unwrap(),
            false,
        );
        let global_index = match duplicate[..] {
            [nearest, ..] => nearest.item,
            [] => {
                let vertex_index = global_vertices.len();
                vertex_kd_tree.add(&vertex, vertex_index);
                global_vertices.push(vertex);
                vertex_index
            }
        };

        local_to_global_indices.push(global_index);
    }

    local_to_global_indices
}

async fn build_terrain(
    chunks: &[(String, Gcnk)],
    merge_radius: f32,
    global_vertices: &mut Vec<[f32; 3]>,
    global_bvhs: &mut Vec<BvhInstance>,
    bvh_cache: &mut IndexMap<String, BvhTemplate>,
    vertex_kd_tree: &mut VertexKdTree,
    obj: &mut String,
) {
    writeln!(obj, "g terrain").expect("Failed to write terrain group");

    for (chunk_index, (asset_name, asset)) in chunks.iter().enumerate() {
        let chunk_to_global_indices = add_vertices(
            asset.chunk.vertices.iter().map(|vertex| vertex.pos),
            global_vertices,
            vertex_kd_tree,
            merge_radius,
        );
        let mut chunk_triangles: Vec<[u16; 3]> = Vec::new();

        for batch in asset.chunk.render_batches.iter() {
            let batch_index_start: usize = batch
                .index_offset
                .try_into()
                .expect("Tried to convert batch index start to usize");
            let batch_index_count = batch
                .index_count
                .try_into()
                .expect("Tried to convert batch index count to usize");
            let batch_index_end: usize = batch_index_start
                .checked_add(batch_index_count)
                .expect("Batch index end is out of bounds of usize");
            let batch_indices = &asset.chunk.indices[batch_index_start..batch_index_end];

            let batch_vertex_start: usize = batch
                .vertex_offset
                .try_into()
                .expect("Tried to convert batch vertex start to usize");
            let batch_vertex_count: usize = batch
                .vertex_count
                .try_into()
                .expect("Tried to convert batch vertex end to usize");
            let batch_vertex_end: usize = batch_vertex_start
                .checked_add(batch_vertex_count)
                .expect("Batch vertex end is out of bounds of usize");
            let batch_vertices = &chunk_to_global_indices[batch_vertex_start..batch_vertex_end];

            let triangles = batch_indices
                .chunks(3)
                .map(|triangle| [triangle[2], triangle[1], triangle[0]]);

            for triangle in triangles.clone().map(|triangle_indices| {
                [
                    vertex_index(batch_vertices, &triangle_indices, 0),
                    vertex_index(batch_vertices, &triangle_indices, 1),
                    vertex_index(batch_vertices, &triangle_indices, 2),
                ]
            }) {
                writeln!(obj, "f {} {} {}", triangle[0], triangle[1], triangle[2])
                    .expect("Failed to write terrain triangle");
            }

            // The triangles' indices count from the batch's first vertex; the chunk's BVH counts from the chunk's
            let batch_offset = u16::try_from(batch_vertex_start)
                .expect("Batch vertex start does not fit in a chunk index");
            chunk_triangles
                .extend(triangles.map(|triangle| triangle.map(|index| index + batch_offset)));
        }

        let chunk_vertices: Vec<[f32; 3]> = asset
            .chunk
            .vertices
            .iter()
            .map(|vertex| vertex.pos)
            .collect();
        let bvh_name = format!("{asset_name}_{chunk_index}");
        let bvh_index = bvh_cache.len();
        global_bvhs.push(BvhInstance::new(
            bvh_index,
            [0.0; 3],
            [0.0; 3],
            1.0,
            chunk_triangles.iter().map(|triangle| {
                [
                    chunk_vertices[usize::from(triangle[0])],
                    chunk_vertices[usize::from(triangle[1])],
                    chunk_vertices[usize::from(triangle[2])],
                ]
            }),
        ));
        bvh_cache.insert(
            bvh_name.clone(),
            BvhTemplate::new(chunk_vertices, chunk_triangles),
        );
    }
}

fn list_adrs(chunks: &[(String, Gcnk)]) -> HashSet<&str> {
    chunks
        .iter()
        .flat_map(|(_, asset)| {
            asset.chunk.tiles.iter().flat_map(|tile| {
                tile.runtime_objects
                    .iter()
                    .map(|runtime_obj| runtime_obj.adr_name.as_str())
            })
        })
        .collect()
}

fn map_to_cdt(adrs: &[(String, Adr)]) -> HashMap<String, Vec<String>> {
    adrs.iter()
        .map(|(asset_name, asset)| {
            (
                asset_name.clone(),
                asset
                    .entries
                    .iter()
                    .flat_map(|entry| match &entry.data {
                        AdrData::Collision { entries } => entries
                            .iter()
                            .map(|entry| match &entry.data {
                                CollisionData::AssetName { name } => name.clone(),
                            })
                            .collect(),
                        _ => Vec::new(),
                    })
                    .collect(),
            )
        })
        .collect()
}

fn unique_cdts(adr_to_cdts: &HashMap<String, Vec<String>>) -> HashSet<&str> {
    adr_to_cdts
        .values()
        .flat_map(|cdts| cdts.iter())
        .map(|asset_name| asset_name.as_str())
        .collect()
}

fn process_cdt(
    cdt_name: String,
    cdt: &Cdt,
    pos: [f32; 3],
    rot: [f32; 3],
    scale: f32,
    merge_radius: f32,
    global_vertices: &mut Vec<[f32; 3]>,
    global_bvhs: &mut Vec<BvhInstance>,
    bvh_cache: &mut IndexMap<String, BvhTemplate>,
    vertex_kd_tree: &mut VertexKdTree,
    obj: &mut String,
) {
    for entry in cdt.entries.iter() {
        let local_to_global_indices = add_vertices(
            entry.vertices.iter().map(|vertex| {
                let rotation = Quat::from_euler(EulerRot::YXZ, rot[0], rot[1], rot[2]);
                let vertex = rotation * (Vec3A::new(vertex[0], vertex[1], vertex[2]) * scale);
                [vertex[0] + pos[0], vertex[1] + pos[1], vertex[2] + pos[2]]
            }),
            global_vertices,
            vertex_kd_tree,
            merge_radius,
        );

        let local_triangles = entry
            .triangles
            .iter()
            .map(|triangle| [triangle[2], triangle[1], triangle[0]]);
        for local_triangle in local_triangles.clone() {
            let global_triangle = [
                vertex_index(&local_to_global_indices, &local_triangle, 0),
                vertex_index(&local_to_global_indices, &local_triangle, 1),
                vertex_index(&local_to_global_indices, &local_triangle, 2),
            ];

            writeln!(
                obj,
                "f {} {} {}",
                global_triangle[0], global_triangle[1], global_triangle[2]
            )
            .expect("Failed to write object triangle");
        }

        let bvh_index = bvh_cache.len();
        bvh_cache.entry(cdt_name.clone()).or_insert_with(|| {
            BvhTemplate::new(entry.vertices.clone(), local_triangles.clone().collect())
        });
        global_bvhs.push(BvhInstance::new(
            bvh_index,
            pos,
            rot,
            scale,
            local_triangles.map(|triangle| {
                [
                    global_vertices[local_to_global_indices[usize::from(triangle[0])]],
                    global_vertices[local_to_global_indices[usize::from(triangle[1])]],
                    global_vertices[local_to_global_indices[usize::from(triangle[2])]],
                ]
            }),
        ));
    }
}

async fn build_objects(
    chunks: &[(String, Gcnk)],
    adr_to_cdts: &HashMap<String, Vec<String>>,
    cdts: &HashMap<String, Cdt>,
    excluded_collision_types: &[u32],
    merge_radius: f32,
    global_vertices: &mut Vec<[f32; 3]>,
    global_bvhs: &mut Vec<BvhInstance>,
    bvh_cache: &mut IndexMap<String, BvhTemplate>,
    vertex_kd_tree: &mut VertexKdTree,
    obj: &mut String,
) {
    let mut written_objects = HashSet::new();

    for (_, asset) in chunks.iter() {
        for tile in asset.chunk.tiles.iter() {
            for runtime_obj in tile.runtime_objects.iter() {
                if !written_objects.insert(runtime_obj.terrain_object_identifier.clone()) {
                    continue;
                }

                let Some(cdt_names) = adr_to_cdts.get(&runtime_obj.adr_name) else {
                    continue;
                };

                let cdts = cdt_names
                    .iter()
                    .filter_map(|cdt_name| {
                        let cdt = cdts.get(cdt_name).map(|cdt| (cdt_name, cdt));
                        if cdt.is_none() {
                            eprintln!("Failed to find CDT {}", cdt_name);
                        }
                        cdt
                    })
                    .filter(|(_, cdt)| !excluded_collision_types.contains(&cdt.collision_type))
                    .collect::<Vec<_>>();
                if cdts.is_empty() {
                    continue;
                }

                writeln!(
                    obj,
                    "g {} {}",
                    runtime_obj.adr_name, runtime_obj.terrain_object_identifier
                )
                .expect("Failed to write object group");

                for (cdt_name, cdt) in cdts {
                    process_cdt(
                        cdt_name.to_owned(),
                        cdt,
                        [runtime_obj.pos[0], runtime_obj.pos[1], runtime_obj.pos[2]],
                        [runtime_obj.rot[0], runtime_obj.rot[1], runtime_obj.rot[2]],
                        runtime_obj.scale,
                        merge_radius,
                        global_vertices,
                        global_bvhs,
                        bvh_cache,
                        vertex_kd_tree,
                        obj,
                    );
                }
            }
        }
    }
}

async fn build_gcnk_mesh(
    args: &Cli,
    global_vertices: &mut Vec<[f32; 3]>,
    global_bvhs: &mut Vec<BvhInstance>,
    bvh_cache: &mut IndexMap<String, BvhTemplate>,
    vertex_kd_tree: &mut VertexKdTree,
    index_obj: &mut String,
) {
    let asset_cache = AssetCache::new(&args.path, &["adr", "cdt", "gcnk"])
        .await
        .expect("Failed to build asset cache");

    let re =
        Regex::new(&format!("^{}_-?\\d+_-?\\d+\\.gcnk$", args.asset)).expect("Invalid chunk regex");
    let gcnk_names = asset_cache
        .filter(&args.asset, |asset_name| re.is_match(asset_name))
        .into_iter();
    let (chunks, errors) = asset_cache.deserialize::<Gcnk>(gcnk_names).await;
    for (asset_name, error) in errors.into_iter() {
        eprintln!(
            "Failed to deserialize GCNK {asset_name} when building navmesh for {}: {error:?}",
            args.asset
        );
    }

    if chunks.is_empty() {
        panic!("No chunks match {}", args.asset);
    }

    build_terrain(
        &chunks,
        args.merge_radius,
        global_vertices,
        global_bvhs,
        bvh_cache,
        vertex_kd_tree,
        index_obj,
    )
    .await;

    let adr_names = list_adrs(&chunks);
    let (adrs, errors) = asset_cache
        .deserialize::<Adr>(adr_names.iter().copied())
        .await;
    for (asset_name, error) in errors.into_iter() {
        eprintln!(
            "Failed to deserialize ADR {asset_name} when building navmesh for {}: {error:?}",
            args.asset
        );
    }

    let adr_to_cdts = map_to_cdt(&adrs);
    let cdt_names = unique_cdts(&adr_to_cdts);
    let (cdts, errors) = asset_cache
        .deserialize::<Cdt>(cdt_names.iter().copied())
        .await;
    for (asset_name, error) in errors.into_iter() {
        eprintln!(
            "Failed to deserialize CDT {asset_name} when building navmesh for {}: {error:?}",
            args.asset
        );
    }

    build_objects(
        &chunks,
        &adr_to_cdts,
        &cdts.into_iter().collect(),
        &args.exclude_collision_type,
        args.merge_radius,
        global_vertices,
        global_bvhs,
        bvh_cache,
        vertex_kd_tree,
        index_obj,
    )
    .await;
}

async fn build_adr_mesh(
    args: &Cli,
    global_vertices: &mut Vec<[f32; 3]>,
    global_bvhs: &mut Vec<BvhInstance>,
    bvh_cache: &mut IndexMap<String, BvhTemplate>,
    vertex_kd_tree: &mut VertexKdTree,
    index_obj: &mut String,
) {
    let asset_cache = AssetCache::new(&args.path, &["adr", "cdt"])
        .await
        .expect("Failed to build asset cache");

    let (adrs, errors) = asset_cache
        .deserialize::<Adr>(iter::once(format!("{}.adr", args.asset).as_str()))
        .await;
    for (asset_name, error) in errors.into_iter() {
        eprintln!("Failed to deserialize ADR {asset_name}: {error:?}");
    }

    if adrs.is_empty() {
        panic!("No ADRs match {}", args.asset);
    }

    let adr_to_cdts = map_to_cdt(&adrs);
    let cdt_names = unique_cdts(&adr_to_cdts);
    let (cdts, errors) = asset_cache
        .deserialize::<Cdt>(cdt_names.iter().copied())
        .await;
    for (asset_name, error) in errors.into_iter() {
        eprintln!(
            "Failed to deserialize CDT {asset_name} when building navmesh for {}: {error:?}",
            args.asset
        );
    }

    for (cdt_name, cdt) in cdts.iter() {
        process_cdt(
            cdt_name.to_owned(),
            cdt,
            [0.0; 3],
            [0.0; 3],
            1.0,
            args.merge_radius,
            global_vertices,
            global_bvhs,
            bvh_cache,
            vertex_kd_tree,
            index_obj,
        );
    }
}

#[tokio::main]
async fn main() {
    let args = Cli::parse();

    let mut global_vertices: Vec<[f32; 3]> = Vec::new();
    let mut global_bvhs: Vec<BvhInstance> = Vec::new();
    let mut bvh_cache: IndexMap<String, BvhTemplate> = IndexMap::new();
    let mut vertex_kd_tree: VertexKdTree = KdTree::new();
    let mut index_obj = String::new();

    match args.mode {
        Mode::Adr => {
            build_adr_mesh(
                &args,
                &mut global_vertices,
                &mut global_bvhs,
                &mut bvh_cache,
                &mut vertex_kd_tree,
                &mut index_obj,
            )
            .await
        }
        Mode::Gzne => {
            build_gcnk_mesh(
                &args,
                &mut global_vertices,
                &mut global_bvhs,
                &mut bvh_cache,
                &mut vertex_kd_tree,
                &mut index_obj,
            )
            .await
        }
    }

    let mut combined_obj = String::new();
    for vertex in global_vertices.iter() {
        writeln!(combined_obj, "v {} {} {}", vertex[0], vertex[1], vertex[2])
            .expect("Failed to write vertex");
    }
    write!(combined_obj, "{}", index_obj).expect("Failed to write all indices");

    match args.output {
        Some(out_path) => {
            fs::write(out_path, combined_obj)
                .await
                .expect("Unable to write to output file");
        }
        None => print!("{}", combined_obj),
    }

    if let Some(bvh_path) = args.bvh {
        let bvh = Bvh::new(bvh_cache.into_values().collect(), global_bvhs);
        let mut file = File::create(bvh_path).expect("Unable to create BVH output file");
        write_bvh(&mut file, &bvh).expect("Unable to write BVH to output file");
    }
}
