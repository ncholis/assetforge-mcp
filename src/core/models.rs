use std::fmt;
use std::path::Path;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::AssetForgeError;

/// Container format of a 3D asset.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum AssetFormat {
    Glb,
    Gltf,
    Obj,
}

impl AssetFormat {
    /// Detects the format from the file extension (case-insensitive).
    pub fn from_path(path: &Path) -> Result<Self, AssetForgeError> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match ext.as_str() {
            "glb" => Ok(Self::Glb),
            "gltf" => Ok(Self::Gltf),
            "obj" => Ok(Self::Obj),
            _ => Err(AssetForgeError::UnsupportedFormat(ext)),
        }
    }
}

impl fmt::Display for AssetFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Glb => "GLB",
            Self::Gltf => "GLTF",
            Self::Obj => "OBJ",
        })
    }
}

/// Axis-aligned bounding box in world space. glTF units are meters.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct BoundingBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub dimensions_meters: [f32; 3],
}

impl BoundingBox {
    pub fn from_min_max(min: [f32; 3], max: [f32; 3]) -> Self {
        Self {
            min,
            max,
            dimensions_meters: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
        }
    }

    /// Largest extent on any axis.
    pub fn largest_dimension(&self) -> f32 {
        self.dimensions_meters.iter().copied().fold(0.0, f32::max)
    }
}

/// One image referenced by the asset.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct TextureInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub mime_type: String,
}

/// Everything `inspect` learns about an asset.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct AssetReport {
    pub path: String,
    pub format: AssetFormat,
    pub file_size_bytes: u64,
    pub vertices: usize,
    pub triangles: usize,
    pub meshes: usize,
    pub materials: usize,
    pub bounding_box: BoundingBox,
    pub textures: Vec<TextureInfo>,
    /// Geometry problems found while reading (empty meshes, zero-volume bounds, NaN positions, ...).
    pub anomalies: Vec<String>,
}

/// Budget a target engine or platform imposes on an asset.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TargetProfile {
    Roblox,
    #[serde(rename = "threejs")]
    ThreeJs,
    Unity,
    Custom {
        max_triangles: usize,
        max_texture_size: u32,
        max_dimensions_meters: f32,
    },
}

impl TargetProfile {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Roblox => "roblox",
            Self::ThreeJs => "threejs",
            Self::Unity => "unity",
            Self::Custom { .. } => "custom",
        }
    }

    pub fn max_triangles(&self) -> usize {
        match self {
            Self::Roblox => 10_000,
            Self::ThreeJs => 50_000,
            Self::Unity => 100_000,
            Self::Custom { max_triangles, .. } => *max_triangles,
        }
    }

    pub fn max_texture_size(&self) -> u32 {
        match self {
            Self::Roblox => 1024,
            Self::ThreeJs => 2048,
            Self::Unity => 4096,
            Self::Custom {
                max_texture_size, ..
            } => *max_texture_size,
        }
    }

    /// Hard size limit; only custom profiles set one.
    pub fn max_dimensions_meters(&self) -> Option<f32> {
        match self {
            Self::Custom {
                max_dimensions_meters,
                ..
            } => Some(*max_dimensions_meters),
            _ => None,
        }
    }
}

impl FromStr for TargetProfile {
    type Err = AssetForgeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "roblox" => Ok(Self::Roblox),
            "threejs" | "three.js" | "three" => Ok(Self::ThreeJs),
            "unity" => Ok(Self::Unity),
            other => Err(AssetForgeError::InvalidOption(format!(
                "unknown target '{other}' (expected roblox, threejs or unity)"
            ))),
        }
    }
}

/// Outcome of checking a report against a [`TargetProfile`].
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct ValidationResult {
    pub passed: bool,
    pub target: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub report: AssetReport,
}

fn default_target_error() -> f32 {
    0.01
}

/// Knobs for [`crate::core::optimize_file`].
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct OptimizeOptions {
    /// Fraction of triangles to keep, 0.05 to 1.0.
    pub target_ratio: f32,
    /// Maximum geometric error relative to mesh extents. Default 0.01 (1%).
    #[serde(default = "default_target_error")]
    pub target_error: f32,
    /// Downscale textures whose width or height exceeds this many pixels.
    #[serde(default)]
    pub max_texture_size: Option<u32>,
    /// Reach `target_ratio` even if it deforms the shape: ignores `target_error`
    /// and may merge or remove disconnected parts.
    #[serde(default)]
    pub aggressive: bool,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        Self {
            target_ratio: 0.5,
            target_error: default_target_error(),
            max_texture_size: None,
            aggressive: false,
        }
    }
}

impl OptimizeOptions {
    pub fn validate(&self) -> Result<(), AssetForgeError> {
        if !(0.05..=1.0).contains(&self.target_ratio) {
            return Err(AssetForgeError::InvalidOption(format!(
                "target_ratio must be between 0.05 and 1.0, got {}",
                self.target_ratio
            )));
        }
        if !(self.target_error.is_finite() && self.target_error >= 0.0) {
            return Err(AssetForgeError::InvalidOption(format!(
                "target_error must be a non-negative number, got {}",
                self.target_error
            )));
        }
        if self.max_texture_size == Some(0) {
            return Err(AssetForgeError::InvalidOption(
                "max_texture_size must be greater than 0".into(),
            ));
        }
        Ok(())
    }
}

/// What [`crate::core::optimize_file`] did.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct OptimizeResult {
    pub input_path: String,
    pub output_path: String,
    pub original_triangles: usize,
    pub optimized_triangles: usize,
    pub reduction_percent: f32,
    /// False when simplification stopped above `target_ratio` (5% tolerance).
    pub target_reached: bool,
    pub original_size_bytes: u64,
    pub optimized_size_bytes: u64,
}
