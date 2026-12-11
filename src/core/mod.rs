//! Pure engine: no `clap`, no `rmcp`. Everything here is callable from tests and other crates.

pub mod inspector;
pub mod models;
pub mod optimizer;
pub mod validator;

pub use inspector::inspect_file;
pub use models::*;
pub use optimizer::optimize_file;
pub use validator::validate_report;
