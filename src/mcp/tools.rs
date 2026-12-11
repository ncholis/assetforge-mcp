//! Tool parameter types and their blocking implementations.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::core::{
    self, AssetReport, OptimizeOptions, OptimizeResult, TargetProfile, ValidationResult,
};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InspectParams {
    /// Absolute path to a .glb, .gltf or .obj file.
    pub file_path: String,
}

/// Built-in target profiles.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    /// Max 10,000 triangles, 1024 px textures.
    Roblox,
    /// Max 50,000 triangles, 2048 px textures.
    Threejs,
    /// Max 100,000 triangles, 4096 px textures.
    Unity,
}

impl From<Target> for TargetProfile {
    fn from(t: Target) -> Self {
        match t {
            Target::Roblox => TargetProfile::Roblox,
            Target::Threejs => TargetProfile::ThreeJs,
            Target::Unity => TargetProfile::Unity,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ValidateParams {
    /// Absolute path to a .glb, .gltf or .obj file.
    pub file_path: String,
    /// Platform budget to check against.
    pub target: Target,
}

fn default_ratio() -> f32 {
    0.5
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OptimizeParams {
    /// Absolute path to the source .glb, .gltf or .obj file.
    pub input_path: String,
    /// Absolute path for the result. Must end in .glb. Parent directories are created.
    pub output_path: String,
    /// Fraction of triangles to keep, 0.05 to 1.0. Default 0.5.
    #[serde(default = "default_ratio")]
    pub target_ratio: f32,
    /// Downscale textures larger than this many pixels on either side (keeps aspect ratio).
    #[serde(default)]
    pub max_texture_size: Option<u32>,
    /// Reach target_ratio even if it deforms the shape. Use only after a run returned
    /// target_reached=false, and tell the user to check the result visually.
    #[serde(default)]
    pub aggressive: bool,
}

pub fn inspect(p: InspectParams) -> Result<AssetReport, String> {
    core::inspect_file(&PathBuf::from(p.file_path)).map_err(|e| e.to_string())
}

pub fn validate(p: ValidateParams) -> Result<ValidationResult, String> {
    let report = core::inspect_file(&PathBuf::from(p.file_path)).map_err(|e| e.to_string())?;
    Ok(core::validate_report(&report, p.target.into()))
}

pub fn optimize(p: OptimizeParams) -> Result<OptimizeResult, String> {
    let opts = OptimizeOptions {
        target_ratio: p.target_ratio,
        max_texture_size: p.max_texture_size,
        aggressive: p.aggressive,
        ..OptimizeOptions::default()
    };
    core::optimize_file(
        &PathBuf::from(p.input_path),
        &PathBuf::from(p.output_path),
        opts,
    )
    .map_err(|e| e.to_string())
}
