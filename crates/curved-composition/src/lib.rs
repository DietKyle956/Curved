//! Process entrypoints for the `curved` binary.
//!
//! Dispatch lives in the binary; each reserved subcommand owns one module here
//! so the stdout, stderr, and exit contracts stay together. The CLI fallback is
//! a shell until the TypeScript parser is ported.

pub mod cli;
pub mod config;
pub mod healthcheck;
pub mod hmac;
pub mod mcp;
pub mod migrate;
pub mod serve;
pub mod version;

use std::process::ExitCode;

pub use cli::run_cli;
pub use healthcheck::run_healthcheck;
pub use hmac::run_hmac;
pub use version::version_line;

/// Reports a reserved subcommand that has no Rust implementation yet.
pub(crate) fn run_unimplemented(name: &str) -> ExitCode {
    eprintln!("curved {name}: not implemented yet");
    ExitCode::FAILURE
}
