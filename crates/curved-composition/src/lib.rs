//! Process entrypoints for the `curved` binary.
//!
//! Dispatch lives in the binary; each reserved subcommand owns one module here
//! so the stdout, stderr, and exit contracts stay together.

pub mod cli;
pub mod config;
pub mod healthcheck;
pub mod hmac;
pub mod mcp;
pub mod migrate;
pub mod serve;
pub mod version;

use std::sync::Arc;

use curved_application::ports::{EventHub, PortError, TokenCodec, WebAuthnEngine};
use curved_postgres::bind::PgPorts;
use curved_postgres::event_hub::PgEventHub;

pub use cli::run_cli;
pub use healthcheck::run_healthcheck;
pub use hmac::run_hmac;
pub use version::version_line;

/// Builds the port bundle shared by `healthcheck`, `mcp`, and the CLI. Those
/// processes never run a ceremony, so they bind `UnavailableEngine`; `curved
/// serve` uses [`connect_ports_with_webauthn`] with the real adapter.
///
/// The pool is lazy, but building it touches Tokio internals, so a caller
/// already inside a runtime must call this in that runtime's context.
pub(crate) fn connect_ports(database_url: &str) -> Result<PgPorts, PortError> {
    let webauthn = Arc::new(curved_webauthn::UnavailableEngine) as Arc<dyn WebAuthnEngine>;
    connect_ports_with_webauthn(database_url, webauthn)
}

/// [`connect_ports`] with a caller-supplied ceremony engine. `curved serve`
/// passes the real adapter; the CLI and MCP keep `UnavailableEngine`.
pub(crate) fn connect_ports_with_webauthn(
    database_url: &str,
    webauthn: Arc<dyn WebAuthnEngine>,
) -> Result<PgPorts, PortError> {
    let tokens = Arc::new(curved_crypto::Sha256TokenCodec::new()) as Arc<dyn TokenCodec>;
    // Construction opens no socket; the LISTEN connection starts on the first
    // subscription, so CLI and MCP paths are unchanged.
    let hub = Arc::new(PgEventHub::new(database_url)) as Arc<dyn EventHub>;
    PgPorts::connect(database_url, tokens, Some(hub), webauthn)
        .map_err(|error| PortError::Backend(error.into()))
}
