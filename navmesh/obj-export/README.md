# obj-export
**obj-export** is a command-line tool to convert .gznk ForgeLight chunks and assets' colliders to .obj files.

## Options
Run the tool with the `--help` flag to view a list of the tool's options.

```
Usage: navmesh-obj-export [OPTIONS] --path <DIR> --zone <ZONE> --merge-radius <RADIUS>

Options:
  -p, --path <DIR>             Path to assets directory
  -m, --mode <MODE>
          Type of asset to read

          Possible values:
          - adr:  Parses collision data from a .adr file
          - gzne: Parses collision data from a .gzne file
  -a, --asset <ASSET>          Name of the asset (without the extension)
  -r, --merge-radius <RADIUS>  Radius in which to merge vertices
  -o, --output <FILE>          Path to output file. If unspecified, prints to stdout
      --bvh <BVH_FILE>         Path to bounding volume hierarchy output file. If unspecified, does not construct BVH
      --exclude-collision-type <TYPE>
          Collision types (the base type in a CDT's header) to leave out of the output; can be repeated. The client
          builds a trigger instead of a solid body for type 5 (gates), for example
  -h, --help                   Print help
  -V, --version                Print version
```

For example,
```shell
$ cargo run --release -- -p C:/path/to/packed/assets -a Combat_Umbara_South_01 -r 0.01 -o umbara.obj --bvh umbara-bvh.gz
```
will generate a .obj file for the `Combat_Umbara_South_01` zone and output to umbara.obj, combining points within ~0.01 of each other.

## Building the Tool
[Install Rust](https://www.rust-lang.org/tools/install). Then run `cargo build` or `cargo build --release` (for an optimized build) from the command line.
