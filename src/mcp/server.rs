use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::stdio;
use rmcp::{Json, ServerHandler, ServiceExt, tool, tool_handler, tool_router};

use super::tools::{self, InspectParams, OptimizeParams, ValidateParams};
use crate::core::{AssetReport, OptimizeResult, ValidationResult};

const INSTRUCTIONS: &str = "Inspect, validate and optimize 3D assets (.glb, .gltf, .obj) on the local filesystem. \
Pass absolute paths. Typical loop: inspect_3d_asset, then validate_3d_asset for the target platform, \
then optimize_3d_asset if validation fails on triangle count or texture size, then validate the output again.";

#[derive(Debug, Clone)]
pub struct AssetForgeServer {
    tool_router: ToolRouter<Self>,
}

impl Default for AssetForgeServer {
    fn default() -> Self {
        Self::new()
    }
}

/// Runs CPU-bound engine work off the async runtime.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<Json<T>, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("worker failed: {e}"))?
        .map(Json)
}

#[tool_router(router = tool_router)]
impl AssetForgeServer {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "inspect_3d_asset",
        description = "Read a .glb, .gltf or .obj file and return its geometry and texture report: \
vertex/triangle/mesh/material counts, world-space bounding box in meters, every texture with \
width, height and MIME type, and geometry anomalies (empty meshes, degenerate triangles, \
zero-volume bounds, NaN positions). Read-only."
    )]
    async fn inspect_3d_asset(
        &self,
        Parameters(p): Parameters<InspectParams>,
    ) -> Result<Json<AssetReport>, String> {
        blocking(move || tools::inspect(p)).await
    }

    #[tool(
        name = "validate_3d_asset",
        description = "Check a 3D asset against a platform budget. Targets: roblox (10k triangles, \
1024 px textures), threejs (50k, 2048 px), unity (100k, 4096 px). Returns passed=true/false, \
errors (budget violations) and warnings (suspicious scale: >100 m or <0.001 m, geometry anomalies), \
plus the full inspection report. Read-only."
    )]
    async fn validate_3d_asset(
        &self,
        Parameters(p): Parameters<ValidateParams>,
    ) -> Result<Json<ValidationResult>, String> {
        blocking(move || tools::validate(p)).await
    }

    #[tool(
        name = "optimize_3d_asset",
        description = "Simplify meshes with meshoptimizer to target_ratio of the original triangle \
count (0.05-1.0, default 0.5), optionally downscale textures above max_texture_size pixels, and \
write a self-contained binary .glb to output_path. Keeps node hierarchy, materials, normals and UVs; \
drops skins, animations and morph targets. Returns target_reached=false when it stopped above the \
ratio; aggressive=true forces it at the cost of shape. Writes a file; never modifies the input."
    )]
    async fn optimize_3d_asset(
        &self,
        Parameters(p): Parameters<OptimizeParams>,
    ) -> Result<Json<OptimizeResult>, String> {
        blocking(move || tools::optimize(p)).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for AssetForgeServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Serves MCP over stdin/stdout until the client disconnects.
///
/// stdout carries JSON-RPC only. All logging must go to stderr.
pub async fn serve_stdio() -> anyhow::Result<()> {
    tracing::info!("assetforge-mcp MCP server listening on stdio");
    let service = AssetForgeServer::new().serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
