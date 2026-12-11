use std::borrow::Cow;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use gltf::mesh::Mode;

use crate::core::models::{AssetFormat, AssetReport, BoundingBox, TextureInfo};
use crate::error::AssetForgeError;

/// Reads a `.glb`, `.gltf` or `.obj` file and reports its geometry, materials and textures.
pub fn inspect_file(path: &Path) -> Result<AssetReport, AssetForgeError> {
    let format = AssetFormat::from_path(path)?;
    let file_size_bytes = fs::metadata(path)
        .map_err(|e| AssetForgeError::io(path, e))?
        .len();

    let mut report = match format {
        AssetFormat::Glb | AssetFormat::Gltf => inspect_gltf(path, format, file_size_bytes)?,
        AssetFormat::Obj => inspect_obj(path, file_size_bytes)?,
    };
    if report.triangles > 0 {
        flag_flat_bounds(&report.bounding_box, &mut report.anomalies);
    }
    Ok(report)
}

// ---------------------------------------------------------------- glTF

/// A parsed glTF document with its binary buffers resolved.
pub(crate) struct LoadedGltf {
    pub doc: gltf::Document,
    pub buffers: Vec<gltf::buffer::Data>,
    pub base: PathBuf,
}

pub(crate) fn load_gltf(path: &Path) -> Result<LoadedGltf, AssetForgeError> {
    let bytes = fs::read(path).map_err(|e| AssetForgeError::io(path, e))?;
    let gltf::Gltf { document, blob } = gltf::Gltf::from_slice_without_validation(&bytes)?;
    validate_gltf(&document)?;
    let base = base_dir(path);
    let buffers = gltf::import_buffers(&document, Some(&base), blob)?;
    Ok(LoadedGltf {
        doc: document,
        buffers,
        base,
    })
}

/// Required extensions that change how geometry is stored, which this crate cannot decode.
const UNREADABLE_EXTENSIONS: [&str; 4] = [
    "KHR_draco_mesh_compression",
    "KHR_meshopt_compression",
    "EXT_meshopt_compression",
    "KHR_mesh_quantization",
];

/// `gltf`'s own validation, minus its rejection of every required extension it does not model.
/// Material, texture and light extensions do not affect geometry, so they are accepted.
fn validate_gltf(doc: &gltf::Document) -> Result<(), AssetForgeError> {
    use gltf::json::validation::{Error, Validate};
    let root = doc.as_json();
    if let Some(ext) = root
        .extensions_required
        .iter()
        .find(|e| UNREADABLE_EXTENSIONS.contains(&e.as_str()))
    {
        return Err(AssetForgeError::InvalidAsset(format!(
            "required extension {ext} is not supported: re-export without geometry compression or quantization"
        )));
    }
    let mut errors = Vec::new();
    root.validate(root, gltf::json::Path::new, &mut |path, error| {
        let path = path();
        if !(error == Error::Unsupported && path.as_str().starts_with("extensionsRequired")) {
            errors.push((path, error));
        }
    });
    if errors.is_empty() {
        Ok(())
    } else {
        Err(gltf::Error::Validation(errors).into())
    }
}

/// Resolves a relative URI, which may or may not be percent-encoded.
fn resolve_uri(base: &Path, uri: &str) -> PathBuf {
    let file = base.join(uri);
    if file.exists() {
        file
    } else {
        base.join(percent_decode(uri))
    }
}

/// Total size of the distinct files an asset references next to itself.
fn external_bytes(files: impl IntoIterator<Item = PathBuf>) -> u64 {
    let unique: std::collections::HashSet<PathBuf> = files.into_iter().collect();
    unique
        .iter()
        .filter_map(|f| fs::metadata(f).ok())
        .map(|m| m.len())
        .sum()
}

fn base_dir(path: &Path) -> PathBuf {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Returns the encoded bytes of an image and its MIME type.
///
/// Images inside a buffer view or in a file are returned as stored. Data-URI images are
/// decoded by `gltf` and re-encoded as PNG.
pub(crate) fn gltf_image_bytes<'a>(
    image: &gltf::Image<'_>,
    loaded: &'a LoadedGltf,
) -> Result<(Cow<'a, [u8]>, String), AssetForgeError> {
    match image.source() {
        gltf::image::Source::View { view, mime_type } => {
            let buffer = &loaded.buffers[view.buffer().index()];
            let end = view.offset() + view.length();
            let bytes = buffer.get(view.offset()..end).ok_or_else(|| {
                AssetForgeError::InvalidAsset(format!(
                    "image {} points outside its buffer",
                    image.index()
                ))
            })?;
            Ok((Cow::Borrowed(bytes), mime_type.to_string()))
        }
        gltf::image::Source::Uri { uri, mime_type } if !uri.starts_with("data:") => {
            let file = resolve_uri(&loaded.base, uri);
            let bytes = fs::read(&file).map_err(|e| AssetForgeError::io(&file, e))?;
            let mime = match mime_type {
                Some(m) => m.to_string(),
                None => guess_mime(&bytes),
            };
            Ok((Cow::Owned(bytes), mime))
        }
        source @ gltf::image::Source::Uri { .. } => {
            let data = gltf::image::Data::from_source(source, Some(&loaded.base), &loaded.buffers)?;
            let img = pixels_to_image(data)?;
            let mut out = Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png)?;
            Ok((Cow::Owned(out.into_inner()), "image/png".into()))
        }
    }
}

fn pixels_to_image(data: gltf::image::Data) -> Result<image::DynamicImage, AssetForgeError> {
    use gltf::image::Format;
    use image::DynamicImage as D;
    let (w, h, px) = (data.width, data.height, data.pixels);
    let bad = || AssetForgeError::InvalidAsset("embedded image has inconsistent size".into());
    Ok(match data.format {
        Format::R8 => D::ImageLuma8(image::ImageBuffer::from_raw(w, h, px).ok_or_else(bad)?),
        Format::R8G8 => D::ImageLumaA8(image::ImageBuffer::from_raw(w, h, px).ok_or_else(bad)?),
        Format::R8G8B8 => D::ImageRgb8(image::ImageBuffer::from_raw(w, h, px).ok_or_else(bad)?),
        Format::R8G8B8A8 => D::ImageRgba8(image::ImageBuffer::from_raw(w, h, px).ok_or_else(bad)?),
        other => {
            return Err(AssetForgeError::InvalidAsset(format!(
                "unsupported embedded image pixel format {other:?}"
            )));
        }
    })
}

fn guess_mime(bytes: &[u8]) -> String {
    image::guess_format(bytes)
        .map(|f| f.to_mime_type().to_string())
        .unwrap_or_else(|_| "application/octet-stream".into())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Converts any triangle-based primitive into a flat triangle list.
/// Returns `None` for points and lines.
pub(crate) fn triangle_list(
    mode: Mode,
    indices: Option<Vec<u32>>,
    vertex_count: usize,
) -> Option<Vec<u32>> {
    let idx = indices.unwrap_or_else(|| (0..vertex_count as u32).collect());
    match mode {
        Mode::Triangles => {
            let mut idx = idx;
            idx.truncate(idx.len() / 3 * 3);
            Some(idx)
        }
        Mode::TriangleStrip => Some(
            (0..idx.len().saturating_sub(2))
                .flat_map(|i| {
                    if i % 2 == 0 {
                        [idx[i], idx[i + 1], idx[i + 2]]
                    } else {
                        [idx[i + 1], idx[i], idx[i + 2]]
                    }
                })
                .collect(),
        ),
        Mode::TriangleFan => Some(
            (1..idx.len().saturating_sub(1))
                .flat_map(|i| [idx[0], idx[i], idx[i + 1]])
                .collect(),
        ),
        Mode::Points | Mode::Lines | Mode::LineLoop | Mode::LineStrip => None,
    }
}

fn mesh_label(mesh: &gltf::Mesh<'_>) -> String {
    match mesh.name() {
        Some(n) => format!("mesh '{n}'"),
        None => format!("mesh #{}", mesh.index()),
    }
}

fn inspect_gltf(
    path: &Path,
    format: AssetFormat,
    file_size_bytes: u64,
) -> Result<AssetReport, AssetForgeError> {
    let loaded = load_gltf(path)?;
    let doc = &loaded.doc;
    let mut anomalies = Vec::new();
    let mut vertices = 0;
    let mut triangles = 0;
    // Local-space positions per mesh, reused for every node instancing that mesh.
    let mut mesh_positions: Vec<Vec<[f32; 3]>> = Vec::new();

    for mesh in doc.meshes() {
        let label = mesh_label(&mesh);
        let mut stats = GeometryStats::default();
        let mut all_positions = Vec::new();
        for prim in mesh.primitives() {
            let reader = prim.reader(|b| loaded.buffers.get(b.index()).map(|d| &d[..]));
            let Some(positions) = reader.read_positions() else {
                anomalies.push(format!(
                    "{label}: primitive {} has no POSITION attribute",
                    prim.index()
                ));
                continue;
            };
            let positions: Vec<[f32; 3]> = positions.collect();
            let indices = reader.read_indices().map(|i| i.into_u32().collect());
            vertices += positions.len();
            if let Some(tris) = triangle_list(prim.mode(), indices, positions.len()) {
                stats.add(&positions, &tris);
            }
            stats.non_finite += positions
                .iter()
                .filter(|p| !p.iter().all(|c| c.is_finite()))
                .count();
            all_positions.extend(positions);
        }
        stats.report(&label, &mut anomalies);
        triangles += stats.triangles;
        mesh_positions.push(all_positions);
    }

    let mut bounds = Bounds::default();
    if let Some(scene) = doc.default_scene().or_else(|| doc.scenes().next()) {
        for node in scene.nodes() {
            visit_node(
                &node,
                IDENTITY,
                &mesh_positions,
                &mut bounds,
                0,
                &mut anomalies,
            );
        }
    }
    if bounds.is_empty() {
        // No scene, or a scene that never references a mesh: fall back to local positions.
        mesh_positions.iter().flatten().for_each(|p| bounds.add(*p));
    }

    let textures = doc
        .images()
        .map(|img| {
            let name = img
                .name()
                .map(str::to_string)
                .unwrap_or_else(|| format!("image_{}", img.index()));
            match gltf_image_bytes(&img, &loaded)
                .and_then(|(bytes, mime)| Ok((image_dimensions(&bytes)?, mime)))
            {
                Ok(((width, height), mime_type)) => TextureInfo {
                    name,
                    width,
                    height,
                    mime_type,
                },
                Err(e) => {
                    anomalies.push(format!("texture '{name}' unreadable: {e}"));
                    TextureInfo {
                        name,
                        width: 0,
                        height: 0,
                        mime_type: "unknown".into(),
                    }
                }
            }
        })
        .collect();

    let buffer_uris = doc.buffers().filter_map(|b| match b.source() {
        gltf::buffer::Source::Uri(uri) => Some(uri),
        gltf::buffer::Source::Bin => None,
    });
    let image_uris = doc.images().filter_map(|i| match i.source() {
        gltf::image::Source::Uri { uri, .. } => Some(uri),
        gltf::image::Source::View { .. } => None,
    });
    let external = external_bytes(
        buffer_uris
            .chain(image_uris)
            .filter(|uri| !uri.starts_with("data:"))
            .map(|uri| resolve_uri(&loaded.base, uri)),
    );

    if doc.meshes().len() == 0 {
        anomalies.push("asset contains no meshes".into());
    }

    Ok(AssetReport {
        path: path.display().to_string(),
        format,
        file_size_bytes: file_size_bytes + external,
        vertices,
        triangles,
        meshes: doc.meshes().len(),
        materials: doc.materials().len(),
        bounding_box: bounds.finish(),
        textures,
        anomalies,
    })
}

/// Reads only the image header, not the pixels.
fn image_dimensions(bytes: &[u8]) -> Result<(u32, u32), AssetForgeError> {
    Ok(image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(image::ImageError::IoError)?
        .into_dimensions()?)
}

type Mat4 = [[f32; 4]; 4];
const IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];
// Deeper hierarchies are almost certainly cyclic (invalid) documents.
const MAX_NODE_DEPTH: usize = 256;

/// Column-major multiply, matching glTF matrix layout.
fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, cell) in col.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

fn transform_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r])
}

fn visit_node(
    node: &gltf::Node<'_>,
    parent: Mat4,
    mesh_positions: &[Vec<[f32; 3]>],
    bounds: &mut Bounds,
    depth: usize,
    anomalies: &mut Vec<String>,
) {
    if depth > MAX_NODE_DEPTH {
        anomalies.push(format!(
            "node hierarchy deeper than {MAX_NODE_DEPTH} levels (cycle?)"
        ));
        return;
    }
    let world = mat_mul(&parent, &node.transform().matrix());
    if let Some(mesh) = node.mesh() {
        for p in &mesh_positions[mesh.index()] {
            bounds.add(transform_point(&world, *p));
        }
    }
    for child in node.children() {
        visit_node(&child, world, mesh_positions, bounds, depth + 1, anomalies);
    }
}

// ---------------------------------------------------------------- OBJ

fn inspect_obj(path: &Path, file_size_bytes: u64) -> Result<AssetReport, AssetForgeError> {
    let (models, materials) = tobj::load_obj(path, &tobj::GPU_LOAD_OPTIONS)?;
    let base = base_dir(path);
    let mut anomalies = Vec::new();
    let mut bounds = Bounds::default();
    let mut vertices = 0;
    let mut triangles = 0;

    for model in &models {
        let positions = model.mesh.positions.as_chunks::<3>().0.to_vec();
        vertices += positions.len();
        let mut stats = GeometryStats::default();
        stats.add(&positions, &model.mesh.indices);
        stats.non_finite += positions
            .iter()
            .filter(|p| !p.iter().all(|c| c.is_finite()))
            .count();
        stats.report(&format!("mesh '{}'", model.name), &mut anomalies);
        triangles += stats.triangles;
        positions.iter().for_each(|p| bounds.add(*p));
    }
    // tobj always yields a placeholder model, so "no meshes" means no model has positions.
    if models.iter().all(|m| m.mesh.positions.is_empty()) {
        anomalies.push("asset contains no meshes".into());
    }

    let materials = materials.unwrap_or_else(|e| {
        anomalies.push(format!("material library not loaded: {e}"));
        Vec::new()
    });
    let mut textures: Vec<TextureInfo> = Vec::new();
    for mat in &materials {
        let maps = [
            &mat.diffuse_texture,
            &mat.normal_texture,
            &mat.specular_texture,
            &mat.ambient_texture,
            &mat.shininess_texture,
            &mat.dissolve_texture,
        ];
        for name in maps.into_iter().flatten() {
            if textures.iter().any(|t| &t.name == name) {
                continue;
            }
            let file = base.join(name);
            let (width, height) = image::image_dimensions(&file).unwrap_or_else(|e| {
                anomalies.push(format!("texture '{name}' unreadable: {e}"));
                (0, 0)
            });
            let mime_type = image::ImageFormat::from_path(&file)
                .map(|f| f.to_mime_type().to_string())
                .unwrap_or_else(|_| "unknown".into());
            textures.push(TextureInfo {
                name: name.clone(),
                width,
                height,
                mime_type,
            });
        }
    }

    // Textures are part of the asset's weight. The .mtl file is negligible and not counted.
    let external = external_bytes(textures.iter().map(|t| base.join(&t.name)));

    Ok(AssetReport {
        path: path.display().to_string(),
        format: AssetFormat::Obj,
        file_size_bytes: file_size_bytes + external,
        vertices,
        triangles,
        meshes: models.len(),
        materials: materials.len(),
        bounding_box: bounds.finish(),
        textures,
        anomalies,
    })
}

// ---------------------------------------------------------------- shared

#[derive(Default)]
struct GeometryStats {
    triangles: usize,
    degenerate: usize,
    out_of_range: usize,
    non_finite: usize,
}

impl GeometryStats {
    fn add(&mut self, positions: &[[f32; 3]], tris: &[u32]) {
        for t in tris.as_chunks::<3>().0 {
            self.triangles += 1;
            let (Some(a), Some(b), Some(c)) = (
                positions.get(t[0] as usize),
                positions.get(t[1] as usize),
                positions.get(t[2] as usize),
            ) else {
                self.out_of_range += 1;
                continue;
            };
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            if n[0] * n[0] + n[1] * n[1] + n[2] * n[2] == 0.0 {
                self.degenerate += 1;
            }
        }
    }

    fn report(&self, label: &str, anomalies: &mut Vec<String>) {
        if self.triangles == 0 {
            anomalies.push(format!("{label}: empty mesh (0 triangles)"));
        }
        if self.degenerate > 0 {
            anomalies.push(format!(
                "{label}: {} degenerate (zero-area) triangles",
                self.degenerate
            ));
        }
        if self.out_of_range > 0 {
            anomalies.push(format!(
                "{label}: {} triangles reference missing vertices",
                self.out_of_range
            ));
        }
        if self.non_finite > 0 {
            anomalies.push(format!(
                "{label}: {} vertices with NaN/Inf positions",
                self.non_finite
            ));
        }
    }
}

struct Bounds {
    min: [f32; 3],
    max: [f32; 3],
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            min: [f32::INFINITY; 3],
            max: [f32::NEG_INFINITY; 3],
        }
    }
}

impl Bounds {
    fn add(&mut self, p: [f32; 3]) {
        if p.iter().all(|c| c.is_finite()) {
            for i in 0..3 {
                self.min[i] = self.min[i].min(p[i]);
                self.max[i] = self.max[i].max(p[i]);
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }

    fn finish(self) -> BoundingBox {
        if self.is_empty() {
            BoundingBox::from_min_max([0.0; 3], [0.0; 3])
        } else {
            BoundingBox::from_min_max(self.min, self.max)
        }
    }
}

fn flag_flat_bounds(bbox: &BoundingBox, anomalies: &mut Vec<String>) {
    let flat: Vec<&str> = ["X", "Y", "Z"]
        .into_iter()
        .zip(bbox.dimensions_meters)
        .filter(|(_, d)| *d == 0.0)
        .map(|(axis, _)| axis)
        .collect();
    match flat.len() {
        0 => {}
        1 => anomalies.push(format!(
            "zero-volume bounding box (flat on {} axis)",
            flat[0]
        )),
        _ => anomalies.push(format!(
            "zero-area bounding box (no extent on {} axes)",
            flat.join(", ")
        )),
    }
}
