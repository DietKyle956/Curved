//! Composition root for the `curved` CLI: reads the process environment and
//! hands argv to `curved_cli::run` with either the PostgreSQL backend or the
//! HTTP API backend selected by `CURVED_API_URL`.

use std::env;
use std::ffi::OsString;
use std::process::ExitCode;

use curved_application::ports::Ports;

use crate::connect_ports;

/// The database the CLI targets when `DATABASE_URL` is unset.
const DEFAULT_DATABASE_URL: &str = "postgres://curved:curved@127.0.0.1:55432/curved";

/// Runs the CLI with the backend selected from the environment.
///
/// A non-empty `CURVED_API_URL` selects the HTTP backend and never opens a
/// database connection. Otherwise `PgPorts::connect` is lazy, so commands such
/// as `--help` never touch the network.
pub fn run_cli(args: &[OsString]) -> ExitCode {
    let _ = dotenvy::dotenv();

    let api_url = env::var("CURVED_API_URL").unwrap_or_default();
    let agent_token = env::var("CURVED_AGENT_TOKEN").unwrap_or_default();
    let ui_token = env::var("CURVED_UI_TOKEN").unwrap_or_default();

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("curved: could not start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    if !api_url.is_empty() {
        let backend =
            curved_cli::RemoteBackend::new(api_url, ui_token, agent_token.clone(), &runtime);
        let deps = curved_cli::CliDeps {
            agent_token,
            backend: &backend,
        };
        return curved_cli::run(args, &deps);
    }

    let database_url = env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DATABASE_URL.to_owned());
    let ports = {
        let _guard = runtime.enter();
        match connect_ports(&database_url) {
            Ok(ports) => ports,
            Err(error) => {
                eprintln!("curved: could not configure the database: {error}");
                return ExitCode::FAILURE;
            }
        }
    };
    let backend =
        curved_cli::LocalBackend::new(&ports as &dyn Ports, &runtime, agent_token.clone());
    let deps = curved_cli::CliDeps {
        agent_token,
        backend: &backend,
    };
    curved_cli::run(args, &deps)
}
