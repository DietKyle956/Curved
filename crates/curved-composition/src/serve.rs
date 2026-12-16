//! `curved serve`: the HTTP server entrypoint.
//!
//! Configuration and the UI-token guard run before any Postgres connection is
//! attempted. The pool is created lazily, the process prints the frozen
//! listening line once the socket is bound, and SIGINT or SIGTERM closes the
//! event hub so open event streams end, drains the server, closes the pool,
//! and exits 0.

use std::process::ExitCode;
use std::sync::Arc;

use curved_application::ports::{Ports, WebAuthnConfig, WebAuthnEngine};
use curved_postgres::bind::PgPorts;

use crate::config::Config;
use crate::connect_ports_with_webauthn;

/// Runs the HTTP server until a shutdown signal arrives.
pub fn run() -> ExitCode {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };

    if config.ui_token.is_empty() {
        eprintln!("CURVED_UI_TOKEN is required to start the HTTP server");
        return ExitCode::FAILURE;
    }

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("curved serve: could not start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(serve(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// Builds the ports, binds the socket, and serves until shutdown.
async fn serve(config: Config) -> Result<(), String> {
    let webauthn = Arc::new(curved_webauthn::Engine) as Arc<dyn WebAuthnEngine>;
    let ports = connect_ports_with_webauthn(&config.database_url, webauthn)
        .map_err(|error| format!("curved serve: could not configure the database: {error}"))?;

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.port))
        .await
        .map_err(|error| {
            format!(
                "curved serve: could not bind to 0.0.0.0:{}: {error}",
                config.port
            )
        })?;

    let ports = Arc::new(ports);
    let http_ports: Arc<dyn Ports> = ports.clone();
    let mcp_ports: Arc<dyn Ports> = ports.clone();
    let mcp_cancellation = tokio_util::sync::CancellationToken::new();
    let mcp_service = curved_mcp::http_service(
        mcp_ports,
        config.mcp_allowed_hosts.clone(),
        mcp_cancellation.clone(),
    );
    let state = curved_http::AppState {
        ports: http_ports,
        ui_token: config.ui_token.clone(),
        webhook_secret: config.webhook_secret.clone(),
        webauthn: WebAuthnConfig {
            rp_id: config.webauthn_rp_id.clone(),
            origins: config.webauthn_origins.clone(),
        },
        cookie_secure: config.cookie_secure,
        spa: curved_http::Spa::new(config.web_dist.clone()),
    };
    let app = curved_http::create_app_with_mcp(state, config.request_log, mcp_service);
    println!("curved listening on http://127.0.0.1:{}", config.port);

    let outcome = curved_http::serve(
        listener,
        app,
        shutdown(Arc::clone(&ports), mcp_cancellation),
    )
    .await;
    ports.close().await;

    outcome.map_err(|error| format!("curved serve: the HTTP server failed: {error}"))
}

/// Waits for SIGINT or SIGTERM, then closes the event hub.
///
/// Closing the hub drops every subscriber's sender, so an open event stream
/// ends instead of holding the drain open. Only then does the future resolve
/// and let the HTTP server drain.
async fn shutdown(ports: Arc<PgPorts>, mcp_cancellation: tokio_util::sync::CancellationToken) {
    wait_for_signal().await;
    mcp_cancellation.cancel();
    if let Some(hub) = ports.hub() {
        hub.close().await;
    }
}

/// Completes on either SIGINT or SIGTERM; other platforms fall back to Ctrl-C.
async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let interrupt = signal(SignalKind::interrupt());
        let terminate = signal(SignalKind::terminate());
        if let (Ok(mut interrupt), Ok(mut terminate)) = (interrupt, terminate) {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }

    let _ = tokio::signal::ctrl_c().await;
}
