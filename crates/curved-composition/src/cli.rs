//! Fallback for every token that is not a reserved subcommand, until the
//! TypeScript CLI parser is ported.

use std::ffi::OsString;
use std::process::ExitCode;

/// Reports that the Rust CLI is not implemented yet, whatever the arguments.
pub fn run_cli(_args: &[OsString]) -> ExitCode {
    eprintln!("curved: the Rust CLI is not implemented yet");
    ExitCode::FAILURE
}
