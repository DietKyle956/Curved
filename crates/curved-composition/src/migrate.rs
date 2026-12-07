//! `curved migrate`: the migration entrypoint, not wired yet.

use std::process::ExitCode;

/// Applies migrations once the postgres adapter is wired.
pub fn run() -> ExitCode {
    crate::run_unimplemented("migrate")
}
