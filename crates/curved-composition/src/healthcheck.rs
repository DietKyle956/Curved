//! `curved healthcheck`: pings Postgres and connects to the local listener.
//!
//! The check needs no UI token. The database half runs `SELECT 1` through a
//! lazily-created pool, and the listener half is a plain TCP connect, so a
//! success proves both the database and the HTTP socket are reachable.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use curved_application::ports::{TokenCodec, WebAuthnEngine};
use curved_postgres::bind::PgPorts;

use crate::config::Config;

const TIMEOUT: Duration = Duration::from_secs(3);

/// Runs both halves of the probe and reports a single exit status.
pub fn run_healthcheck() -> ExitCode {
    match probe() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("curved healthcheck: {message}");
            ExitCode::FAILURE
        }
    }
}

fn probe() -> Result<(), String> {
    let config = Config::from_env()?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start the runtime: {error}"))?;

    let tokens = Arc::new(curved_crypto::Sha256TokenCodec::new()) as Arc<dyn TokenCodec>;
    let webauthn = Arc::new(curved_webauthn::UnavailableEngine) as Arc<dyn WebAuthnEngine>;
    // Building the lazy pool touches Tokio internals even though it opens no
    // connection, so it must run inside the runtime context.
    let ports = {
        let _guard = runtime.enter();
        PgPorts::connect(&config.database_url, tokens, None, webauthn)
            .map_err(|error| format!("could not configure the database: {error}"))?
    };

    let ping = runtime.block_on(ports.ping());
    runtime.block_on(ports.close());
    ping.map_err(|error| format!("database ping failed: {error}"))?;

    let address = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port));
    TcpStream::connect_timeout(&address, TIMEOUT)
        .map(|_| ())
        .map_err(|error| format!("could not connect to {address}: {error}"))
}
