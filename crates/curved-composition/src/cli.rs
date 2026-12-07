//! Composition root for the `curved` CLI: reads the process environment,
//! binds the real PostgreSQL ports, and hands argv to `curved_cli::run`.

use std::env;
use std::ffi::OsString;
use std::process::ExitCode;
use std::sync::Arc;

use curved_application::ports::{TokenCodec, WebAuthnEngine};

/// The database the CLI targets when `DATABASE_URL` is unset.
const DEFAULT_DATABASE_URL: &str = "postgres://curved:curved@127.0.0.1:55432/curved";

/// Runs the CLI with the ports bound from the environment.
///
/// Only the database URL is required up front; `PgPorts::connect` is lazy, so
/// commands such as `--help` never touch the network.
pub fn run_cli(args: &[OsString]) -> ExitCode {
    let _ = dotenvy::dotenv();

    let database_url = env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DATABASE_URL.to_owned());
    let agent_token = env::var("CURVED_AGENT_TOKEN").unwrap_or_default();

    let tokens = Arc::new(curved_crypto::Sha256TokenCodec::new()) as Arc<dyn TokenCodec>;
    let webauthn = Arc::new(curved_webauthn::UnavailableEngine) as Arc<dyn WebAuthnEngine>;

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

    let ports = {
        let _guard = runtime.enter();
        match curved_postgres::bind::PgPorts::connect(&database_url, tokens, None, webauthn) {
            Ok(ports) => ports,
            Err(error) => {
                eprintln!("curved: could not configure the database: {error}");
                return ExitCode::FAILURE;
            }
        }
    };

    let deps = curved_cli::CliDeps {
        agent_token,
        ports: &ports,
        runtime: &runtime,
    };
    curved_cli::run(args, &deps)
}
