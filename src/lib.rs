//! JOONS 3.0 · JOONS Check 261218
//!
//! Read-only Windows and Linux host snapshot library and MCP server.

pub mod argus;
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

/// Keep CLI children off the interactive desktop, including redirected commands.
fn background_async(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    let command = tokio::process::Command::new(program);
    #[cfg(windows)]
    {
        let mut command = command;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    }
    #[cfg(not(windows))]
    command
}
