use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use gltf::mesh::Mode;
use image::ImageFormat;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use serde_json::{Map, Value, json};

use crate::core::inspector::{gltf_image_bytes, inspect_file, load_gltf, triangle_list};
use crate::core::models::{AssetFormat, OptimizeOptions, OptimizeResult};
use crate::error::AssetForgeError;

const MODE_TRIANGLES: u32 = 4;
const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;
const FLOAT: u32 = 5126;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;
const JPEG_QUALITY: u8 = 90;
const NORMAL_WEIGHT: f32 = 0.5;
const UV_WEIGHT: f32 = 0.5;

/// Extensions that describe data this optimizer re-encodes as plain float/index buffers.
const DROPPED_EXTENSIONS: [&str; 4] = [
    "KHR_draco_mesh_compression",
    "KHR_meshopt_compression",
    "EXT_meshopt_compression",
    "KHR_mesh_quantization",
];

/// Simplifies meshes, optionally downsizes textures, and writes a self-contained `.glb`.
///
/// glTF input keeps its node hierarchy, materials, samplers, cameras and extension data.
/// Skins, animations and morph targets are dropped: simplification invalidates them.
pub fn optimize_file(
    input: &Path,
    output: &Path,
    opts: OptimizeOptions,
) -> Result<OptimizeResult, AssetForgeError> {
    opts.validate()?;
    if AssetFormat::from_path(output).ok() != Some(AssetFormat::Glb) {
        return Err(AssetForgeError::InvalidOption(format!(
            "output must be a .glb file, got '{}'",
            output.display()
        )));
    }

    let original = inspect_file(input)?;
    let glb = match original.format {
        AssetFormat::Glb | AssetFormat::Gltf => rebuild_gltf(input, &opts)?,
        AssetFormat::Obj => rebuild_obj(input, &opts)?,
    };

    if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| AssetForgeError::io(dir, e))?;
    }
    fs::write(output, &glb).map_err(|e| AssetForgeError::io(output, e))?;

    // Re-reading the output proves it is a valid glTF and gives the real numbers.
    let optimized = inspect_file(output)?;
    let reduction_percent = if original.triangles > 0 {
        (1.0 - optimized.triangles as f32 / original.triangles as f32) * 100.0
    } else {
        0.0
    };

    let target = (original.triangles as f32 * opts.target_ratio).round() as usize;
    let target_reached = optimized.triangles <= target + (target / 20).max(original.meshes);

    Ok(OptimizeResult {
        target_reached,
        input_path: input.display().to_string(),
        output_path: output.display().to_string(),
        original_triangles: original.triangles,
        optimized_triangles: optimized.triangles,
        reduction_percent,
        original_size_bytes: original.file_size_bytes,
        optimized_size_bytes: optimized.file_size_bytes,
    })
}

// ---------------------------------------------------------------- geometry

/// One draw call worth of de-indexed attribute streams.
struct Prim {
    mode: u32,
    positions: Vec<[f32; 3]>,
    normals: Option<Vec<[f32; 3]>>,
    tangents: Option<Vec<[f32; 4]>>,
    uv0: Option<Vec<[f32; 2]>>,
    uv1: Option<Vec<[f32; 2]>>,
    colors: Option<Vec<[f32; 4]>>,
    indices: Vec<u32>,
    material: Option<usize>,
    /// Source primitive JSON, so `extensions` and `extras` survive the rewrite.
    source: Map<String, Value>,
}

impl Prim {
    fn check_indices(&self) -> Result<(), AssetForgeError> {
        let n = self.positions.len();
        match self.indices.iter().find(|&&i| i as usize >= n) {
            Some(i) => Err(AssetForgeError::InvalidAsset(format!(
                "index {i} out of range for {n} vertices"
            ))),
            None => Ok(()),
        }
    }

    fn simplify(&mut self, opts: &OptimizeOptions) -> Result<(), AssetForgeError> {
        if self.mode != MODE_TRIANGLES || opts.target_ratio >= 1.0 {
            return Ok(());
        }
        let triangles = self.indices.len() / 3;
        let target_count = ((triangles as f32 * opts.target_ratio).round() as usize).max(1) * 3;
        if target_count >= self.indices.len() {
            return Ok(());
        }
        let adapter = meshopt::VertexDataAdapter::new(
            meshopt::utilities::typed_to_bytes(&self.positions),
            std::mem::size_of::<[f32; 3]>(),
            0,
        )
        .map_err(|e| AssetForgeError::InvalidAsset(format!("meshopt: {e}")))?;
        // Only the index buffer changes: kept vertices retain their normals, UVs and colors.
        // Normals and UVs join the error metric, so shading and texture mapping are not smeared.
        let (attributes, weights) = self.attributes();
        // One entry per vertex: the C side reads it whenever the pointer is non-null.
        let unlocked = vec![false; self.positions.len()];
        let collapse = |error: f32, options: meshopt::SimplifyOptions| {
            meshopt::simplify_with_attributes_and_locks(
                &self.indices,
                &adapter,
                &attributes,
                &weights,
                weights.len() * std::mem::size_of::<f32>(),
                &unlocked,
                target_count,
                error,
                options,
                None,
            )
        };
        let mut result = collapse(opts.target_error, meshopt::SimplifyOptions::None);
        let limit = target_count + target_count / 20;
        if opts.aggressive && result.len() > limit {
            result = collapse(1.0, meshopt::SimplifyOptions::Prune);
            if result.len() > limit || result.is_empty() {
                // Last resort: vertex clustering, which ignores topology.
                let sloppy =
                    meshopt::simplify_sloppy(&self.indices, &adapter, target_count, 1.0, None);
                if !sloppy.is_empty() {
                    result = sloppy;
                }
            }
        }
        // An empty index accessor is invalid glTF: keep the primitive as it was.
        if !result.is_empty() {
            self.indices = result;
        }
        Ok(())
    }

    /// Interleaved normal and UV values per vertex, with their weights in the error metric.
    fn attributes(&self) -> (Vec<f32>, Vec<f32>) {
        let mut weights = Vec::new();
        if self.normals.is_some() {
            weights.extend([NORMAL_WEIGHT; 3]);
        }
        if self.uv0.is_some() {
            weights.extend([UV_WEIGHT; 2]);
        }
        let mut data = Vec::with_capacity(self.positions.len() * weights.len());
        for i in 0..self.positions.len() {
            if let Some(n) = &self.normals {
                data.extend(n[i]);
            }
            if let Some(uv) = &self.uv0 {
                data.extend(uv[i]);
            }
        }
        (data, weights)
    }

    /// Drops unreferenced vertices and orders the rest by first use (vertex-fetch friendly).
    fn compact(&mut self) {
        let mut remap = vec![u32::MAX; self.positions.len()];
        let mut order: Vec<u32> = Vec::new();
        for i in &mut self.indices {
            let slot = &mut remap[*i as usize];
            if *slot == u32::MAX {
                *slot = order.len() as u32;
                order.push(*i);
            }
            *i = *slot;
        }
        fn pick<T: Copy>(v: &[T], order: &[u32]) -> Vec<T> {
            order.iter().map(|&i| v[i as usize]).collect()
        }
        self.positions = pick(&self.positions, &order);
        self.normals = self.normals.as_deref().map(|v| pick(v, &order));
        self.tangents = self.tangents.as_deref().map(|v| pick(v, &order));
        self.uv0 = self.uv0.as_deref().map(|v| pick(v, &order));
        self.uv1 = self.uv1.as_deref().map(|v| pick(v, &order));
        self.colors = self.colors.as_deref().map(|v| pick(v, &order));
    }
}

/// Keeps an attribute stream only when it has one entry per vertex.
fn per_vertex<T>(v: Option<Vec<T>>, n: usize) -> Option<Vec<T>> {
    v.filter(|v| v.len() == n)
}

// ---------------------------------------------------------------- GLB writer

#[derive(Default)]
struct GlbBuilder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl GlbBuilder {
    fn push_view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut view = json!({
            "buffer": 0,
            "byteOffset": self.bin.len(),
            "byteLength": bytes.len(),
        });
        if let Some(t) = target {
            view["target"] = json!(t);
        }
        self.bin.extend_from_slice(bytes);
        self.views.push(view);
        self.views.len() - 1
    }

    fn push_floats<const N: usize>(
        &mut self,
        data: &[[f32; N]],
        kind: &str,
        with_bounds: bool,
    ) -> usize {
        let bytes: Vec<u8> = data
            .iter()
            .flatten()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let view = self.push_view(&bytes, Some(ARRAY_BUFFER));
        let mut accessor = json!({
            "bufferView": view,
            "componentType": FLOAT,
            "count": data.len(),
            "type": kind,
        });
        if with_bounds {
            let finite = || data.iter().filter(|v| v.iter().all(|c| c.is_finite()));
            let min: [f32; N] =
                std::array::from_fn(|i| finite().map(|v| v[i]).fold(f32::INFINITY, f32::min));
            let max: [f32; N] =
                std::array::from_fn(|i| finite().map(|v| v[i]).fold(f32::NEG_INFINITY, f32::max));
            let clean = |a: [f32; N]| a.map(|c| if c.is_finite() { c } else { 0.0 });
            accessor["min"] = json!(clean(min).as_slice());
            accessor["max"] = json!(clean(max).as_slice());
        }
        self.accessors.push(accessor);
        self.accessors.len() - 1
    }

    fn push_indices(&mut self, indices: &[u32], vertex_count: usize) -> usize {
        let (bytes, component): (Vec<u8>, u32) = if vertex_count <= u16::MAX as usize {
            (
                indices
                    .iter()
                    .flat_map(|&i| (i as u16).to_le_bytes())
                    .collect(),
                UNSIGNED_SHORT,
            )
        } else {
            (
                indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
                UNSIGNED_INT,
            )
        };
        let view = self.push_view(&bytes, Some(ELEMENT_ARRAY_BUFFER));
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": component,
            "count": indices.len(),
            "type": "SCALAR",
        }));
        self.accessors.len() - 1
    }

    fn push_prim(&mut self, p: &Prim) -> Value {
        let n = p.positions.len();
        let mut attributes = json!({ "POSITION": self.push_floats(&p.positions, "VEC3", true) });
        if let Some(v) = &p.normals {
            attributes["NORMAL"] = json!(self.push_floats(v, "VEC3", false));
        }
        if let Some(v) = &p.tangents {
            attributes["TANGENT"] = json!(self.push_floats(v, "VEC4", false));
        }
        if let Some(v) = &p.uv0 {
            attributes["TEXCOORD_0"] = json!(self.push_floats(v, "VEC2", false));
        }
        if let Some(v) = &p.uv1 {
            attributes["TEXCOORD_1"] = json!(self.push_floats(v, "VEC2", false));
        }
        if let Some(v) = &p.colors {
            attributes["COLOR_0"] = json!(self.push_floats(v, "VEC4", false));
        }
        let mut prim = p.source.clone();
        prim.remove("targets");
        if let Some(ext) = prim.get_mut("extensions").and_then(Value::as_object_mut) {
            ext.retain(|name, _| !DROPPED_EXTENSIONS.contains(&name.as_str()));
        }
        prim.insert("attributes".into(), attributes);
        prim.insert("indices".into(), json!(self.push_indices(&p.indices, n)));
        prim.insert("mode".into(), json!(p.mode));
        if let Some(m) = p.material {
            prim.insert("material".into(), json!(m));
        }
        Value::Object(prim)
    }

    /// Simplifies every primitive and returns the glTF `meshes` array.
    fn push_meshes(
        &mut self,
        meshes: Vec<(Map<String, Value>, Vec<Prim>)>,
        opts: &OptimizeOptions,
    ) -> Result<Value, AssetForgeError> {
        let mut out = Vec::with_capacity(meshes.len());
        for (index, (mut mesh, prims)) in meshes.into_iter().enumerate() {
            if prims.is_empty() {
                return Err(AssetForgeError::InvalidAsset(format!(
                    "mesh {index} has no primitive with vertex positions"
                )));
            }
            let mut json_prims = Vec::with_capacity(prims.len());
            for mut p in prims {
                p.check_indices()?;
                p.simplify(opts)?;
                p.compact();
                json_prims.push(self.push_prim(&p));
            }
            mesh.remove("weights");
            mesh.insert("primitives".into(), Value::Array(json_prims));
            out.push(Value::Object(mesh));
        }
        Ok(Value::Array(out))
    }

    fn finish(self, mut root: Value) -> Result<Vec<u8>, AssetForgeError> {
        let mut bin = self.bin;
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        // Merged, not replaced: `asset.copyright` carries attribution.
        root["asset"]["version"] = json!("2.0");
        root["asset"]["generator"] = json!(concat!("assetforge-mcp ", env!("CARGO_PKG_VERSION")));
        root["buffers"] = json!([{ "byteLength": bin.len() }]);
        root["bufferViews"] = Value::Array(self.views);
        root["accessors"] = Value::Array(self.accessors);
        let glb = gltf::binary::Glb {
            header: gltf::binary::Header {
                magic: *b"glTF",
                version: 2,
                length: 0, // computed by to_vec
            },
            json: Cow::Owned(serde_json::to_vec(&root)?),
            bin: Some(Cow::Owned(bin)),
        };
        Ok(glb.to_vec()?)
    }
}

// ---------------------------------------------------------------- textures

/// Downscales an encoded image so neither side exceeds `max`, keeping aspect ratio and format.
fn fit_texture<'a>(
    bytes: Cow<'a, [u8]>,
    mime: String,
    max: Option<u32>,
) -> Result<(Cow<'a, [u8]>, String), AssetForgeError> {
    let Some(max) = max else {
        return Ok((bytes, mime));
    };
    let img = image::load_from_memory(&bytes)?;
    if img.width().max(img.height()) <= max {
        return Ok((bytes, mime));
    }
    let resized = img.resize(max, max, FilterType::Lanczos3);
    let mut out = Cursor::new(Vec::new());
    let mime = match ImageFormat::from_mime_type(&mime) {
        Some(ImageFormat::Jpeg) => {
            image::DynamicImage::ImageRgb8(resized.to_rgb8())
                .write_with_encoder(JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY))?;
            mime
        }
        Some(ImageFormat::WebP) => {
            resized.write_to(&mut out, ImageFormat::WebP)?;
            mime
        }
        _ => {
            resized.write_to(&mut out, ImageFormat::Png)?;
            "image/png".to_string()
        }
    };
    Ok((Cow::Owned(out.into_inner()), mime))
}

// ---------------------------------------------------------------- glTF input

/// The document exactly as authored. `gltf`'s typed model drops extensions it does not know.
fn source_json(path: &Path) -> Result<Value, AssetForgeError> {
    let bytes = fs::read(path).map_err(|e| AssetForgeError::io(path, e))?;
    if bytes.starts_with(b"glTF") {
        let glb = gltf::binary::Glb::from_slice(&bytes)?;
        Ok(serde_json::from_slice(&glb.json)?)
    } else {
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn rebuild_gltf(input: &Path, opts: &OptimizeOptions) -> Result<Vec<u8>, AssetForgeError> {
    let loaded = load_gltf(input)?;
    let doc = &loaded.doc;
    let mut builder = GlbBuilder::default();
    let mut root = source_json(input)?;
    let object = |v: &Value| v.as_object().cloned().unwrap_or_default();

    let instanced = root["nodes"].as_array().is_some_and(|nodes| {
        nodes
            .iter()
            .any(|n| n["extensions"]["EXT_mesh_gpu_instancing"].is_object())
    });
    if instanced {
        return Err(AssetForgeError::InvalidAsset(
            "optimize does not support EXT_mesh_gpu_instancing".into(),
        ));
    }

    let mut meshes = Vec::new();
    for mesh in doc.meshes() {
        let mut prims = Vec::new();
        for prim in mesh.primitives() {
            let reader = prim.reader(|b| loaded.buffers.get(b.index()).map(|d| &d[..]));
            let Some(positions) = reader.read_positions() else {
                tracing::warn!(
                    mesh = mesh.index(),
                    prim = prim.index(),
                    "primitive without POSITION dropped"
                );
                continue;
            };
            let positions: Vec<[f32; 3]> = positions.collect();
            let n = positions.len();
            if n == 0 {
                // glTF forbids accessors with count 0.
                continue;
            }
            let indices: Option<Vec<u32>> = reader.read_indices().map(|i| i.into_u32().collect());
            let (mode, indices) = match triangle_list(prim.mode(), indices.clone(), n) {
                Some(tris) => (MODE_TRIANGLES, tris),
                None => (
                    prim.mode().as_gl_enum(),
                    indices.unwrap_or_else(|| (0..n as u32).collect()),
                ),
            };
            if prim.mode() != Mode::Triangles && mode == MODE_TRIANGLES {
                tracing::debug!(mesh = mesh.index(), "triangle strip/fan converted to list");
            }
            prims.push(Prim {
                mode,
                normals: per_vertex(reader.read_normals().map(Iterator::collect), n),
                tangents: per_vertex(reader.read_tangents().map(Iterator::collect), n),
                uv0: per_vertex(reader.read_tex_coords(0).map(|t| t.into_f32().collect()), n),
                uv1: per_vertex(reader.read_tex_coords(1).map(|t| t.into_f32().collect()), n),
                colors: per_vertex(
                    reader.read_colors(0).map(|c| c.into_rgba_f32().collect()),
                    n,
                ),
                positions,
                indices,
                material: prim.material().index(),
                source: object(&root["meshes"][mesh.index()]["primitives"][prim.index()]),
            });
        }
        meshes.push((object(&root["meshes"][mesh.index()]), prims));
    }
    if doc.skins().len() > 0 || doc.animations().len() > 0 {
        tracing::warn!("skins and animations are not preserved by optimize");
    }

    let has_meshes = !meshes.is_empty();
    if has_meshes {
        root["meshes"] = builder.push_meshes(meshes, opts)?;
    }

    let mut images = Vec::new();
    for img in doc.images() {
        let (bytes, mime) = gltf_image_bytes(&img, &loaded)?;
        let (bytes, mime) = fit_texture(bytes, mime, opts.max_texture_size)?;
        let view = builder.push_view(&bytes, None);
        let mut entry = object(&root["images"][img.index()]);
        entry.remove("uri");
        entry.insert("bufferView".into(), json!(view));
        entry.insert("mimeType".into(), json!(mime));
        images.push(Value::Object(entry));
    }

    let obj = root
        .as_object_mut()
        .ok_or_else(|| AssetForgeError::InvalidAsset("glTF root is not an object".into()))?;
    for key in ["animations", "skins", "images"] {
        obj.remove(key);
    }
    if !images.is_empty() {
        obj.insert("images".into(), Value::Array(images));
    }
    if let Some(nodes) = obj.get_mut("nodes").and_then(Value::as_array_mut) {
        for node in nodes.iter_mut().filter_map(Value::as_object_mut) {
            node.remove("skin");
            node.remove("weights");
        }
    }
    for key in ["extensionsUsed", "extensionsRequired"] {
        if let Some(list) = obj.get_mut(key).and_then(Value::as_array_mut) {
            list.retain(|e| !DROPPED_EXTENSIONS.contains(&e.as_str().unwrap_or_default()));
            if list.is_empty() {
                obj.remove(key);
            }
        }
    }

    builder.finish(root)
}

// ---------------------------------------------------------------- OBJ input

fn rebuild_obj(input: &Path, opts: &OptimizeOptions) -> Result<Vec<u8>, AssetForgeError> {
    let (models, materials) = tobj::load_obj(input, &tobj::GPU_LOAD_OPTIONS)?;
    // Skips tobj's empty placeholder model: glTF forbids zero-count accessors.
    let models: Vec<_> = models
        .into_iter()
        .filter(|m| !m.mesh.positions.is_empty())
        .collect();
    if models.is_empty() {
        return Err(AssetForgeError::InvalidAsset(
            "OBJ contains no geometry to optimize".into(),
        ));
    }
    let materials = materials.unwrap_or_else(|e| {
        tracing::warn!("material library not loaded: {e}");
        Vec::new()
    });
    let base = input.parent().unwrap_or(Path::new("."));
    let mut builder = GlbBuilder::default();

    let meshes = models
        .iter()
        .map(|m| {
            let mesh = &m.mesh;
            let positions = mesh.positions.as_chunks::<3>().0.to_vec();
            let n = positions.len();
            let prim = Prim {
                mode: MODE_TRIANGLES,
                normals: per_vertex(Some(mesh.normals.as_chunks::<3>().0.to_vec()), n),
                tangents: None,
                // OBJ UV origin is bottom-left, glTF is top-left.
                uv0: per_vertex(
                    Some(
                        mesh.texcoords
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| [c[0], 1.0 - c[1]])
                            .collect(),
                    ),
                    n,
                ),
                uv1: None,
                colors: per_vertex(
                    Some(
                        mesh.vertex_color
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .map(|c| [c[0], c[1], c[2], 1.0])
                            .collect(),
                    ),
                    n,
                ),
                positions,
                indices: mesh.indices.clone(),
                material: mesh.material_id.filter(|&i| i < materials.len()),
                source: Map::new(),
            };
            let mut named = Map::new();
            named.insert("name".into(), json!(m.name));
            (named, vec![prim])
        })
        .collect();
    let meshes_json = builder.push_meshes(meshes, opts)?;

    // Each distinct texture file becomes one image + one texture.
    let mut texture_index: HashMap<String, Option<usize>> = HashMap::new();
    let mut images = Vec::new();
    let mut load_texture = |name: &Option<String>,
                            builder: &mut GlbBuilder|
     -> Result<Option<usize>, AssetForgeError> {
        let Some(name) = name else { return Ok(None) };
        if let Some(idx) = texture_index.get(name) {
            return Ok(*idx);
        }
        let file = base.join(name);
        let idx = match fs::read(&file) {
            Ok(bytes) => {
                let mime = image::guess_format(&bytes)?.to_mime_type().to_string();
                let (bytes, mime) = fit_texture(Cow::Owned(bytes), mime, opts.max_texture_size)?;
                let view = builder.push_view(&bytes, None);
                images.push(json!({ "bufferView": view, "mimeType": mime, "name": name }));
                Some(images.len() - 1)
            }
            Err(e) => {
                tracing::warn!("texture {} skipped: {e}", file.display());
                None
            }
        };
        texture_index.insert(name.clone(), idx);
        Ok(idx)
    };

    let mut materials_json = Vec::new();
    for mat in &materials {
        let d = mat.diffuse.unwrap_or([0.8, 0.8, 0.8]);
        let alpha = mat.dissolve.unwrap_or(1.0);
        let mut pbr = json!({
            "baseColorFactor": [d[0], d[1], d[2], alpha],
            "metallicFactor": 0.0,
            "roughnessFactor": 1.0,
        });
        if let Some(t) = load_texture(&mat.diffuse_texture, &mut builder)? {
            pbr["baseColorTexture"] = json!({ "index": t });
        }
        let mut material = json!({ "name": mat.name, "pbrMetallicRoughness": pbr });
        if let Some(t) = load_texture(&mat.normal_texture, &mut builder)? {
            material["normalTexture"] = json!({ "index": t });
        }
        if alpha < 1.0 {
            material["alphaMode"] = json!("BLEND");
        }
        materials_json.push(material);
    }

    let nodes: Vec<Value> = models
        .iter()
        .enumerate()
        .map(|(i, m)| json!({ "mesh": i, "name": m.name }))
        .collect();
    let mut root = json!({
        "scene": 0,
        "scenes": [{ "nodes": (0..nodes.len()).collect::<Vec<_>>() }],
        "nodes": nodes,
        "meshes": meshes_json,
    });
    if !materials_json.is_empty() {
        root["materials"] = Value::Array(materials_json);
    }
    if !images.is_empty() {
        // One texture per image, in the same order, so texture index == image index.
        root["textures"] =
            Value::Array((0..images.len()).map(|i| json!({ "source": i })).collect());
        root["images"] = Value::Array(images);
    }
    builder.finish(root)
}
