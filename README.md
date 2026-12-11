<div align="center">

![assetforge-mcp](assets/banner.svg)

[![Rust](https://img.shields.io/badge/rust-2024_edition-F74C00?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-38BDF8)](LICENSE)
[![CI](https://github.com/ncholis/assetforge-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/ncholis/assetforge-mcp/actions/workflows/ci.yml)
[![MCP](https://img.shields.io/badge/MCP-stdio_server-0D1117)](https://modelcontextprotocol.io)

</div>

`assetforge-mcp` inspects, validates and simplifies `.glb`, `.gltf` and `.obj` files in milliseconds from a single native binary: no Blender, no GPU, no Python.
Run it as a CLI in your build pipeline, or as an MCP server so an AI agent can check and fix 3D assets on its own.

```text
┌──────────────┐  stdio JSON-RPC  ┌─────────────────────────── assetforge-mcp ───────────────────────────┐
│   AI agent   │ ───────────────▶ │  mcp::server   inspect_3d_asset  validate_3d_asset  optimize_3d_asset │
│ Claude Code  │ ◀─────────────── │       │                                                              │
│ Cursor, ...  │   typed results  │       ▼                                                              │
└──────────────┘                  │  core   inspector ─▶ validator        optimizer (meshopt + image)    │
                                  └───────────┬──────────────────────────────────┬────────────────────────┘
                                              │ reads                            │ writes
                                       .glb .gltf .obj                     optimized .glb
```

## Results

Left: original. Right: `assetforge-mcp optimize` output, rendered in Blender with the same camera and lighting.

![Original and optimized models side by side](assets/results.jpg)

| Model | Triangles | Size | Command | Visual result |
|-------|----------:|-----:|---------|---------------|
| ToyCar | 108,936 → 12,337 | 5.2 → 2.2 MB | `--ratio 0.087 --max-texture 1024` | Practically identical |
| Rock cliff | 194,080 → 9,703 | 8.0 → 2.8 MB | `--ratio 0.05 --max-texture 1024` | Same with textures; fine cracks gone from the bare mesh |
| Power poles | 200,610 → 6,736 | 11.8 → 5.2 MB | `--ratio 0.05 --max-texture 1024 --aggressive` | Broken: thin poles disappear |

The default mode protects the shape and may stop above the requested ratio (ToyCar was asked for 8.7% and kept 11.3%). `--aggressive` always pushes further and suits only objects seen from far away.

Across 648 real-world `.glb`/`.gltf` files, all 648 could be inspected.

Models: ToyCar from the [Khronos glTF Sample Assets](https://github.com/KhronosGroup/glTF-Sample-Assets), the others from [Poly Haven](https://polyhaven.com), all CC0.

## Features

- **Inspect**: vertices, triangles, meshes, materials, world-space bounding box in meters (node transforms applied), every texture with size and MIME type.
- **Detect anomalies**: empty meshes, degenerate triangles, out-of-range indices, NaN positions, zero-volume bounds, unreadable textures.
- **Validate** against Roblox, three.js or Unity budgets. Exit code `0` on pass, `1` on fail: drop it into CI.
- **Optimize**: meshoptimizer simplification to a target ratio, Lanczos3 texture downscaling, output is one self-contained `.glb`.
- **MCP server** over stdio with three typed tools and JSON Schema parameters. Nothing but JSON-RPC is ever written to stdout.

## Installation

**1. crates.io** (needs Rust 1.89+ and a C++ compiler for meshoptimizer)

```sh
cargo install assetforge-mcp
```

**2. Prebuilt binaries**: download the archive for Linux x86_64, Windows x86_64 or macOS arm64 from [GitHub Releases](https://github.com/ncholis/assetforge-mcp/releases), check it against its `.sha256` file, and put `assetforge-mcp` on your `PATH`. No toolchain needed.

**MCP bundle**: releases also ship `assetforge-mcp-<tag>.mcpb`, one file with all three binaries for clients that install [MCPB](https://github.com/modelcontextprotocol/mcpb) bundles, such as Claude Desktop (open the file to install). The macOS binary is arm64 only.

**3. From source**

```sh
git clone https://github.com/ncholis/assetforge-mcp.git
cd assetforge-mcp
cargo install --path . --locked
```

## MCP setup

The server command is `assetforge-mcp serve`. Use the absolute path to the binary if it is not on `PATH`.

**Claude Code**

```sh
claude mcp add assetforge -- assetforge-mcp serve
```

Add `--scope user` to make it available in every project.

**Claude Desktop**: `claude_desktop_config.json` (Settings → Developer → Edit Config)

```json
{
  "mcpServers": {
    "assetforge": {
      "command": "assetforge-mcp",
      "args": ["serve"]
    }
  }
}
```

**Cursor**: `.cursor/mcp.json` in the project, or `~/.cursor/mcp.json` globally

```json
{
  "mcpServers": {
    "assetforge": {
      "command": "assetforge-mcp",
      "args": ["serve"]
    }
  }
}
```

### Tools

| Tool | Parameters | Returns |
|------|-----------|---------|
| `inspect_3d_asset` | `file_path` | `AssetReport` |
| `validate_3d_asset` | `file_path`, `target`: `roblox` \| `threejs` \| `unity` | `ValidationResult` (`passed`, `errors`, `warnings`, `report`) |
| `optimize_3d_asset` | `input_path`, `output_path`, `target_ratio` (0.05–1.0, default 0.5), `max_texture_size` (optional), `aggressive` (optional) | `OptimizeResult` |

Pass absolute paths. Tool errors (missing file, bad option) come back as MCP tool errors with a readable message, not protocol errors. Set `RUST_LOG=debug` to see server logs on stderr.

## CLI

```text
assetforge-mcp inspect  <FILE> [--json]
assetforge-mcp validate <FILE> --target <roblox|threejs|unity> [--json]
assetforge-mcp optimize <INPUT> -o <OUTPUT.glb> [--ratio 0.5] [--error 0.01] [--max-texture 1024] [--aggressive]
assetforge-mcp serve
```

Exit codes: `0` success or validation passed, `1` validation failed, `2` error (unreadable file, invalid option).

### inspect

```console
$ assetforge-mcp inspect sphere.glb
sphere.glb

format      GLB
size        471.0 KB (482,268 bytes)
meshes      1
materials   1
vertices    8,385
triangles   16,128
dimensions  2.000 x 2.000 x 2.000 m
bounds min  [-1.000, -1.000, -1.000]
bounds max  [1.000, 1.000, 1.000]

textures    1
  albedo     1280x640  image/png

anomalies   none
```

`--json` prints the same report as JSON, the exact shape the MCP tool returns.

### validate

```console
$ assetforge-mcp validate sphere.glb --target roblox
FAIL  sphere.glb  (target: roblox)

triangles   16,128 / 10,000
texture px  1280 / 1024
  error     triangle count 16128 exceeds roblox limit of 10000
  error     texture 'albedo' is 1280x640, roblox limit is 1024px
$ echo $?
1
```

### optimize

```console
$ assetforge-mcp optimize sphere.glb -o sphere.roblox.glb --ratio 0.5 --max-texture 1024
sphere.glb -> sphere.roblox.glb

triangles   16,128 -> 8,063  (-50.0%)
size        471.0 KB -> 196.5 KB

$ assetforge-mcp validate sphere.roblox.glb --target roblox
PASS  sphere.roblox.glb  (target: roblox)

triangles   8,063 / 10,000
texture px  1024 / 1024
```

## Target profiles

| Profile | Max triangles | Max texture size | Typical use |
|---------|--------------:|-----------------:|-------------|
| `roblox` | 10,000 | 1024 px | Roblox MeshPart import limit |
| `threejs` | 50,000 | 2048 px | Web viewers, mobile-friendly WebGL |
| `unity` | 100,000 | 4096 px | Hero assets in desktop/console games |

Every profile also warns, without failing, when any dimension exceeds 100 m or the largest dimension is below 0.001 m: the usual sign of a centimeter/millimeter export mistake.
`TargetProfile::Custom { max_triangles, max_texture_size, max_dimensions_meters }` is available from the library API.

## Optimizer behavior

- Simplifies every triangle primitive with `meshopt::simplify` (default error bound 1% of mesh extents). Triangle strips and fans become lists. Points and lines pass through.
- Only the index buffer is rewritten, so kept vertices keep their exact normals, tangents, UVs and colors. Unused vertices are dropped and the rest reordered for vertex-fetch locality.
- Keeps node hierarchy and transforms, scenes, cameras, materials, textures and samplers.
- `--ratio` is a goal, not a guarantee: seams, borders and disconnected parts (foliage) can stop the simplifier early. The result then says so (`target_reached: false`). `--aggressive` forces the ratio with vertex clustering, at a visible cost in shape. Check the output in a viewer.
- Required material and texture extensions (`KHR_texture_transform`, `KHR_materials_*`, ...) are accepted and their data is preserved. Required Draco, meshopt compression and mesh quantization are rejected with an error.
- Drops skins, animations and morph targets (simplification invalidates them), and Draco/meshopt compression (output is uncompressed float data).
- Textures above `--max-texture` are resized with Lanczos3, aspect ratio preserved, re-encoded in the source format (JPEG at quality 90). All images end up embedded in the `.glb`.
- OBJ input is converted to glTF: MTL diffuse color and diffuse/normal maps become PBR materials.

## Library use

The engine in `src/core` has no CLI or MCP dependencies:

```rust
use assetforge_mcp::core::{inspect_file, validate_report, optimize_file, OptimizeOptions, TargetProfile};

let report = inspect_file("chair.glb".as_ref())?;
let result = validate_report(&report, TargetProfile::Roblox);
if !result.passed {
    optimize_file("chair.glb".as_ref(), "chair.lod1.glb".as_ref(), OptimizeOptions::default())?;
}
```

## Development

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The integration tests generate a 16,128-triangle textured `.glb` in the system temp directory and run the full inspect → validate → optimize → re-inspect loop on it.

## Registry

MCP Registry name: `mcp-name: io.github.ncholis/assetforge-mcp`

## License

[MIT](LICENSE) © 2026 ncholis
