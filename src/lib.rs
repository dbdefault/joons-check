//! JOONS 3.0 · JOONS Check 261218
//!
//! Read-only Windows and Linux host snapshot library and MCP server.

pub mod collector;
pub mod config;
pub mod error;
pub mod ip;
pub mod mcp;
pub mod schema;
pub mod ssh;

pub const PRODUCT: &str = "JOONS 3.0";
pub const MODULE: &str = "JOONS Check 261218";
pub const REVISION: &str = "261218";
pub const SCHEMA_VERSION: u32 = 1;
pub const BUILD_COMMIT: &str = env!("JOONS_BUILD_COMMIT");
mod history;
