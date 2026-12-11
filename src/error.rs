use std::path::PathBuf;

use thiserror::Error;

/// Every failure the core engine can report.
#[derive(Debug, Error)]
pub enum AssetForgeError {
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("unsupported file format '{0}' (expected .glb, .gltf or .obj)")]
    UnsupportedFormat(String),

    #[error("invalid glTF: {0}")]
    Gltf(#[from] gltf::Error),

    #[error("invalid OBJ: {0}")]
    Obj(#[from] tobj::LoadError),

    #[error("image error: {0}")]
    Image(#[from] image::ImageError),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid asset: {0}")]
    InvalidAsset(String),

    #[error("invalid option: {0}")]
    InvalidOption(String),
}

impl AssetForgeError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
