//! `assetforge-mcp`: inspect, validate and optimize 3D assets (`.glb`, `.gltf`, `.obj`).
//!
//! [`core`] holds the engine and has no CLI or MCP dependencies.
//! [`mcp`] exposes the engine as Model Context Protocol tools over stdio.

pub mod core;
pub mod error;
pub mod mcp;

pub use error::AssetForgeError;
