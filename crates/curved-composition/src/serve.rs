//! `curved serve`: the HTTP server entrypoint, not wired yet.

use std::process::ExitCode;

/// Runs the HTTP server once the adapter and runtime are wired.
pub fn run() -> ExitCode {
    crate::run_unimplemented("serve")
}
