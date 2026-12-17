//! `curved mcp`: the stdio MCP server entrypoint.
//!
//! Configuration mirrors the TypeScript composition root: a `.env` file in the
//! working directory is loaded without overriding set variables, `DATABASE_URL`
//! falls back to the development database, and `CURVED_AGENT_TOKEN` defaults to
//! an empty string. `CURVED_UI_TOKEN` is read only from the process environment
//! before `.env` is loaded and never from a `.env` file, so a working-directory
//! `.env` cannot escalate an agent MCP server to the human actor. A non-empty
//! UI token resolves as the human operator; otherwise the agent token is looked
//! up on every tool call. Neither value is ever printed.

use std::process::ExitCode;
use std::sync::Arc;

use curved_application::ports::Ports;

use crate::config::DEFAULT_DATABASE_URL;
use crate::connect_ports;

/// Runs the MCP stdio server until stdin ends or the process is signalled.
pub fn run() -> ExitCode {
    // Capture the UI token only from the process environment before dotenv
    // runs. Loading it from a working-directory `.env` would let a server
    // config escalate an agent MCP server to the human actor.
    let explicit_ui_token = std::env::var("CURVED_UI_TOKEN").ok();
    let _ = dotenvy::dotenv();

    let database_url = match std::env::var("DATABASE_URL") {
        Ok(value) if !value.is_empty() => value,
        _ => DEFAULT_DATABASE_URL.to_owned(),
    };
    let agent_token = std::env::var("CURVED_AGENT_TOKEN").unwrap_or_default();
    let ui_token = explicit_ui_token.unwrap_or_default();

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("curved mcp: could not start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(serve(database_url, agent_token, ui_token)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("curved mcp: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Builds the ports, serves MCP over stdio, and closes the pool on the way out.
/// The server closes its transport and the pool is drained for both stdin EOF
/// and SIGINT/SIGTERM.
async fn serve(database_url: String, agent_token: String, ui_token: String) -> Result<(), String> {
    let ports = connect_ports(&database_url)
        .map_err(|error| format!("could not configure the database: {error}"))?;

    let ports = Arc::new(ports);
    let mcp_ports: Arc<dyn Ports> = ports.clone();
    let server = curved_mcp::McpServer::new(mcp_ports, agent_token, ui_token);

    let outcome = curved_mcp::serve(server).await;
    ports.close().await;
    outcome
}
