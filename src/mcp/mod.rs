//! MCP server: exposes the core engine as three typed tools over stdio JSON-RPC.

pub mod server;
pub mod tools;

pub use server::{AssetForgeServer, serve_stdio};
