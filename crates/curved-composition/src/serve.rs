//! `curved serve`: the HTTP server entrypoint.
//!
//! Configuration and the UI-token guard run before any Postgres connection is
//! attempted. The pool is created lazily, the process prints the frozen
//! listening line once the socket is bound, and SIGINT or SIGTERM drains the
//! server, closes the pool, and exits 0.

use std::process::ExitCode;
use std::sync::Arc;

use curved_application::ports::Ports;

use crate::config::Config;
use crate::connect_ports;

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
    let ports = connect_ports(&config.database_url)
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
    let state = curved_http::AppState {
        ports: http_ports,
        ui_token: config.ui_token.clone(),
        webhook_secret: config.webhook_secret.clone(),
        rp_id: config.webauthn_rp_id.clone(),
        cookie_secure: config.cookie_secure,
    };
    let app = curved_http::create_app(state, config.request_log);
    println!("curved listening on http://127.0.0.1:{}", config.port);

    let outcome = curved_http::serve(listener, app).await;
    ports.close().await;

    outcome.map_err(|error| format!("curved serve: the HTTP server failed: {error}"))
}
