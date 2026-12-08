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
use std::sync::Arc;

use curved_application::ports::{PortError, TokenCodec, WebAuthnEngine};
use curved_postgres::bind::PgPorts;

pub use cli::run_cli;
pub use healthcheck::run_healthcheck;
pub use hmac::run_hmac;
pub use version::version_line;

/// Builds the port bundle shared by `serve`, `healthcheck`, and the CLI.
///
/// The pool is lazy, but building it touches Tokio internals, so a caller
/// already inside a runtime must call this in that runtime's context.
pub(crate) fn connect_ports(database_url: &str) -> Result<PgPorts, PortError> {
    let tokens = Arc::new(curved_crypto::Sha256TokenCodec::new()) as Arc<dyn TokenCodec>;
    let webauthn = Arc::new(curved_webauthn::UnavailableEngine) as Arc<dyn WebAuthnEngine>;
    PgPorts::connect(database_url, tokens, None, webauthn)
        .map_err(|error| PortError::Backend(error.into()))
}

/// Reports a reserved subcommand that has no Rust implementation yet.
pub(crate) fn run_unimplemented(name: &str) -> ExitCode {
    eprintln!("curved {name}: not implemented yet");
    ExitCode::FAILURE
}
