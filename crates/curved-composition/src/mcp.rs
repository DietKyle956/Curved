//! `curved mcp`: the stdio MCP server entrypoint, not wired yet.

use std::process::ExitCode;

/// Runs the MCP server once the adapter and runtime are wired.
pub fn run() -> ExitCode {
    crate::run_unimplemented("mcp")
}
