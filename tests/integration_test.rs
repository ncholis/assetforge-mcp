//! End-to-end tests: build real .glb/.obj files in the temp dir, then inspect, validate and optimize them.

use std::f32::consts::PI;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use assetforge_mcp::core::{
    AssetFormat, OptimizeOptions, TargetProfile, inspect_file, optimize_file, validate_report,
};
use serde_json::{Value, json};

const SLICES: u32 = 128;
const STACKS: u32 = 64;
const SPHERE_VERTICES: usize = ((SLICES + 1) * (STACKS + 1)) as usize; // 8,385
const SPHERE_TRIANGLES: usize = (2 * SLICES * (STACKS - 1)) as usize; // 16,128
const TEX_W: u32 = 1280;
const TEX_H: u32 = 640;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("assetforge-test-{}-{name}", std::process::id()))
}

fn write_sphere_glb(name: &str, scale: f32) -> PathBuf {
    let (root, bin) = sphere_parts(scale);
    let path = temp_path(name);
    std::fs::write(&path, glb_bytes(&root, &bin)).unwrap();
    path
}

/// UV sphere of radius 1 with normals, UVs and one embedded PNG texture.
fn sphere_parts(scale: f32) -> (Value, Vec<u8>) {
    let mut positions = Vec::new();
    let mut uvs = Vec::new();
    for i in 0..=STACKS {
        let theta = PI * i as f32 / STACKS as f32;
        for j in 0..=SLICES {
            let phi = 2.0 * PI * j as f32 / SLICES as f32;
            positions.push([
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            ]);
            uvs.push([j as f32 / SLICES as f32, i as f32 / STACKS as f32]);
        }
    }
    let normals = positions.clone(); // unit sphere: normal == position
    let mut indices: Vec<u32> = Vec::new();
    for i in 0..STACKS {
        for j in 0..SLICES {
            let a = i * (SLICES + 1) + j;
            let b = a + SLICES + 1;
            if i != 0 {
                indices.extend([a, b, a + 1]);
            }
            if i != STACKS - 1 {
                indices.extend([b, b + 1, a + 1]);
            }
        }
    }
    assert_eq!(positions.len(), SPHERE_VERTICES);
    assert_eq!(indices.len() / 3, SPHERE_TRIANGLES);

    let texture = image::RgbaImage::from_fn(TEX_W, TEX_H, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    });
    let mut png = Cursor::new(Vec::new());
    texture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();

    let mut bin = Vec::new();
    let mut views = Vec::new();
    let mut push = |bytes: Vec<u8>, bin: &mut Vec<u8>| {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        views.push(json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len() }));
        bin.extend(bytes);
        views.len() - 1
    };
    let floats = |v: &[f32]| v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
    let v_pos = push(floats(positions.as_flattened()), &mut bin);
    let v_nrm = push(floats(normals.as_flattened()), &mut bin);
    let v_uv = push(floats(uvs.as_flattened()), &mut bin);
    let v_idx = push(
        indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
        &mut bin,
    );
    let v_img = push(png, &mut bin);
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let root = json!({
        "asset": { "version": "2.0", "generator": "assetforge-mcp tests" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0, "name": "sphere", "scale": [scale, scale, scale] }],
        "meshes": [{ "name": "sphere", "primitives": [{
            "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 },
            "indices": 3,
            "material": 0
        }]}],
        "materials": [{ "name": "albedo", "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }],
        "textures": [{ "source": 0 }],
        "images": [{ "bufferView": v_img, "mimeType": "image/png", "name": "albedo" }],
        "accessors": [
            { "bufferView": v_pos, "componentType": 5126, "count": SPHERE_VERTICES, "type": "VEC3",
              "min": [-1.0, -1.0, -1.0], "max": [1.0, 1.0, 1.0] },
            { "bufferView": v_nrm, "componentType": 5126, "count": SPHERE_VERTICES, "type": "VEC3" },
            { "bufferView": v_uv, "componentType": 5126, "count": SPHERE_VERTICES, "type": "VEC2" },
            { "bufferView": v_idx, "componentType": 5125, "count": indices.len(), "type": "SCALAR" }
        ],
        "bufferViews": views,
        "buffers": [{ "byteLength": bin.len() }]
    });

    (root, bin)
}

/// JSON chunk of a GLB file.
fn glb_json(path: &Path) -> Value {
    let bytes = std::fs::read(path).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&bytes[20..20 + len]).unwrap()
}

/// Minimal GLB container writer, independent of the crate under test.
fn glb_bytes(root: &Value, bin: &[u8]) -> Vec<u8> {
    let mut json = serde_json::to_vec(root).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend(b"glTF");
    out.extend(2u32.to_le_bytes());
    out.extend((total as u32).to_le_bytes());
    out.extend((json.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(json);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    out
}

fn assert_close(actual: [f32; 3], expected: [f32; 3], tol: f32) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= tol,
            "axis {i}: {actual:?} vs {expected:?}"
        );
    }
}

#[test]
fn inspect_reports_exact_geometry_and_bounds() {
    let path = write_sphere_glb("inspect.glb", 1.0);
    let r = inspect_file(&path).unwrap();

    assert_eq!(r.format, AssetFormat::Glb);
    assert_eq!(r.vertices, SPHERE_VERTICES);
    assert_eq!(r.triangles, SPHERE_TRIANGLES);
    assert_eq!(r.meshes, 1);
    assert_eq!(r.materials, 1);
    assert_eq!(r.file_size_bytes, std::fs::metadata(&path).unwrap().len());
    assert_close(r.bounding_box.min, [-1.0; 3], 1e-4);
    assert_close(r.bounding_box.max, [1.0; 3], 1e-4);
    assert_close(r.bounding_box.dimensions_meters, [2.0; 3], 1e-4);
    assert_eq!(r.textures.len(), 1);
    assert_eq!(r.textures[0].name, "albedo");
    assert_eq!((r.textures[0].width, r.textures[0].height), (TEX_W, TEX_H));
    assert_eq!(r.textures[0].mime_type, "image/png");
    assert!(
        r.anomalies.is_empty(),
        "unexpected anomalies: {:?}",
        r.anomalies
    );
}

#[test]
fn inspect_applies_node_transforms_to_bounds() {
    let path = write_sphere_glb("scaled.glb", 250.0);
    let r = inspect_file(&path).unwrap();
    assert_close(r.bounding_box.dimensions_meters, [500.0; 3], 0.05);

    let v = validate_report(&r, TargetProfile::Unity);
    assert!(v.passed, "scale alone must not fail: {:?}", v.errors);
    assert!(
        v.warnings.iter().any(|w| w.contains("centimeters")),
        "expected unit-scale warning, got {:?}",
        v.warnings
    );
}

#[test]
fn validate_fails_strict_profile_and_passes_after_optimize() {
    let input = write_sphere_glb("validate.glb", 1.0);
    let output = temp_path("validate.opt.glb");

    let before = validate_report(&inspect_file(&input).unwrap(), TargetProfile::Roblox);
    assert!(!before.passed);
    assert_eq!(before.target, "roblox");
    assert!(
        before.errors.iter().any(|e| e.contains("triangle count")),
        "{:?}",
        before.errors
    );
    assert!(
        before.errors.iter().any(|e| e.contains("albedo")),
        "{:?}",
        before.errors
    );

    let threejs = validate_report(&inspect_file(&input).unwrap(), TargetProfile::ThreeJs);
    assert!(threejs.passed, "{:?}", threejs.errors);

    let opts = OptimizeOptions {
        target_ratio: 0.5,
        max_texture_size: Some(1024),
        ..OptimizeOptions::default()
    };
    optimize_file(&input, &output, opts).unwrap();
    let after = validate_report(&inspect_file(&output).unwrap(), TargetProfile::Roblox);
    assert!(after.passed, "errors after optimize: {:?}", after.errors);
}

#[test]
fn optimize_reduces_triangles_and_writes_valid_glb() {
    let input = write_sphere_glb("optimize.glb", 1.0);
    let output = temp_path("optimize.out.glb");
    let opts = OptimizeOptions {
        target_ratio: 0.25,
        max_texture_size: Some(512),
        ..OptimizeOptions::default()
    };
    let res = optimize_file(&input, &output, opts).unwrap();

    assert_eq!(res.original_triangles, SPHERE_TRIANGLES);
    let target = SPHERE_TRIANGLES / 4;
    assert!(res.optimized_triangles > 0);
    assert!(
        res.optimized_triangles <= target + target / 20,
        "{} triangles, target {target}",
        res.optimized_triangles
    );
    assert!(res.reduction_percent >= 70.0, "{}", res.reduction_percent);
    assert!(res.optimized_size_bytes < res.original_size_bytes);

    // Output must re-read as a valid GLB with the same shape, material and a resized texture.
    let r = inspect_file(&output).unwrap();
    assert_eq!(r.format, AssetFormat::Glb);
    assert_eq!(r.triangles, res.optimized_triangles);
    assert_eq!(r.meshes, 1);
    assert_eq!(r.materials, 1);
    assert!(r.vertices < SPHERE_VERTICES);
    assert_close(r.bounding_box.dimensions_meters, [2.0; 3], 0.1);
    assert_eq!(r.textures.len(), 1);
    assert_eq!((r.textures[0].width, r.textures[0].height), (512, 256));
    assert!(r.anomalies.is_empty(), "{:?}", r.anomalies);
}

#[test]
fn optimize_ratio_one_keeps_every_triangle() {
    let input = write_sphere_glb("ratio1.glb", 1.0);
    let output = temp_path("ratio1.out.glb");
    let opts = OptimizeOptions {
        target_ratio: 1.0,
        ..OptimizeOptions::default()
    };
    let res = optimize_file(&input, &output, opts).unwrap();
    assert_eq!(res.optimized_triangles, SPHERE_TRIANGLES);
    let r = inspect_file(&output).unwrap();
    // The first top-pole and last bottom-pole vertex are never indexed; compaction drops them.
    assert_eq!(r.vertices, SPHERE_VERTICES - 2);
    assert_eq!((r.textures[0].width, r.textures[0].height), (TEX_W, TEX_H));
}

#[test]
fn optimize_rejects_bad_options() {
    let input = write_sphere_glb("bad-opts.glb", 1.0);
    let bad_ratio = OptimizeOptions {
        target_ratio: 0.01,
        ..OptimizeOptions::default()
    };
    assert!(optimize_file(&input, &temp_path("bad.glb"), bad_ratio).is_err());
    assert!(optimize_file(&input, &temp_path("bad.gltf"), OptimizeOptions::default()).is_err());
}

#[test]
fn inspect_and_optimize_obj() {
    let path = temp_path("cube.obj");
    let obj = "o cube\n\
        v 0 0 0\nv 2 0 0\nv 2 2 0\nv 0 2 0\nv 0 0 2\nv 2 0 2\nv 2 2 2\nv 0 2 2\n\
        f 1 2 3 4\nf 5 8 7 6\nf 1 5 6 2\nf 2 6 7 3\nf 3 7 8 4\nf 4 8 5 1\n";
    std::fs::write(&path, obj).unwrap();

    let r = inspect_file(&path).unwrap();
    assert_eq!(r.format, AssetFormat::Obj);
    assert_eq!(r.vertices, 8);
    assert_eq!(r.triangles, 12);
    assert_eq!(r.meshes, 1);
    assert_close(r.bounding_box.min, [0.0; 3], 0.0);
    assert_close(r.bounding_box.max, [2.0; 3], 0.0);

    let out = temp_path("cube.glb");
    let opts = OptimizeOptions {
        target_ratio: 1.0,
        ..OptimizeOptions::default()
    };
    let res = optimize_file(&path, &out, opts).unwrap();
    assert_eq!(res.optimized_triangles, 12);
    assert_eq!(inspect_file(&out).unwrap().format, AssetFormat::Glb);
}

#[test]
fn flags_empty_and_unsupported_inputs() {
    let path = temp_path("empty.obj");
    std::fs::write(&path, "# nothing\n").unwrap();
    let r = inspect_file(&path).unwrap();
    assert_eq!(r.triangles, 0);
    assert!(r.anomalies.iter().any(|a| a.contains("no meshes")));
    assert!(!validate_report(&r, TargetProfile::Unity).passed);

    assert!(inspect_file(&temp_path("model.fbx")).is_err());
    assert!("roblox".parse::<TargetProfile>().is_ok());
    assert!("blender".parse::<TargetProfile>().is_err());
}

#[test]
fn required_material_extensions_are_read_and_preserved() {
    let (mut root, bin) = sphere_parts(1.0);
    let names = json!(["KHR_materials_transmission", "KHR_texture_transform"]);
    root["extensionsUsed"] = names.clone();
    root["extensionsRequired"] = names;
    let transmission = json!({ "transmissionFactor": 0.5 });
    let transform = json!({ "scale": [2.0, 2.0] });
    root["materials"][0]["extensions"]["KHR_materials_transmission"] = transmission.clone();
    root["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["extensions"]["KHR_texture_transform"] =
        transform.clone();
    let input = temp_path("ext.glb");
    std::fs::write(&input, glb_bytes(&root, &bin)).unwrap();

    assert_eq!(inspect_file(&input).unwrap().triangles, SPHERE_TRIANGLES);

    let output = temp_path("ext.out.glb");
    optimize_file(&input, &output, OptimizeOptions::default()).unwrap();
    let out = glb_json(&output);
    let material = &out["materials"][0];
    assert_eq!(
        material["extensions"]["KHR_materials_transmission"],
        transmission
    );
    assert_eq!(
        material["pbrMetallicRoughness"]["baseColorTexture"]["extensions"]["KHR_texture_transform"],
        transform
    );
    assert_eq!(out["extensionsRequired"], root["extensionsRequired"]);
}

#[test]
fn rejects_compressed_geometry_with_a_clear_message() {
    let (mut root, bin) = sphere_parts(1.0);
    root["extensionsUsed"] = json!(["KHR_draco_mesh_compression"]);
    root["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
    let input = temp_path("draco.glb");
    std::fs::write(&input, glb_bytes(&root, &bin)).unwrap();
    let message = inspect_file(&input).unwrap_err().to_string();
    assert!(message.contains("KHR_draco_mesh_compression"), "{message}");
}

/// Disconnected quads, like foliage: edge collapse alone cannot remove any of them.
#[test]
fn aggressive_reaches_the_target_on_disconnected_geometry() {
    let mut obj = String::new();
    for i in 0..900 {
        let (x, y) = ((i % 30) as f32, (i / 30) as f32);
        let (x1, y1, base) = (x + 0.5, y + 0.5, i * 4 + 1);
        obj += &format!("v {x} {y} 0\nv {x1} {y} 0\nv {x1} {y1} 0\nv {x} {y1} 0\n");
        obj += &format!("f {} {} {} {}\n", base, base + 1, base + 2, base + 3);
    }
    let input = temp_path("quads.obj");
    std::fs::write(&input, obj).unwrap();

    let opts = OptimizeOptions {
        target_ratio: 0.1,
        ..OptimizeOptions::default()
    };
    let plain = optimize_file(&input, &temp_path("quads.plain.glb"), opts.clone()).unwrap();
    assert!(!plain.target_reached, "{plain:?}");

    let opts = OptimizeOptions {
        aggressive: true,
        ..opts
    };
    let forced = optimize_file(&input, &temp_path("quads.forced.glb"), opts).unwrap();
    assert!(forced.target_reached, "{forced:?}");
    assert!(forced.optimized_triangles > 0 && forced.optimized_triangles <= 180);
}

#[test]
fn gltf_size_includes_external_buffers_and_images() {
    let (mut root, bin) = sphere_parts(1.0);
    let png_view = root["images"][0]["bufferView"].as_u64().unwrap() as usize;
    let view = &root["bufferViews"][png_view];
    let offset = view["byteOffset"].as_u64().unwrap() as usize;
    let png = bin[offset..offset + view["byteLength"].as_u64().unwrap() as usize].to_vec();

    let pid = std::process::id();
    let bin_name = format!("assetforge-test-{pid}-ext size.bin");
    let png_name = format!("assetforge-test-{pid}-ext.png");
    // Percent-encoded on purpose: URIs with spaces must resolve.
    root["buffers"][0]["uri"] = json!(bin_name.replace(' ', "%20"));
    root["images"][0] = json!({ "uri": png_name, "name": "albedo" });
    std::fs::write(std::env::temp_dir().join(&bin_name), &bin).unwrap();
    std::fs::write(std::env::temp_dir().join(&png_name), &png).unwrap();
    let input = temp_path("external.gltf");
    let json = serde_json::to_vec(&root).unwrap();
    std::fs::write(&input, &json).unwrap();

    let report = inspect_file(&input).unwrap();
    assert_eq!(
        report.file_size_bytes,
        (json.len() + bin.len() + png.len()) as u64
    );
}
