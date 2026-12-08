//! Environment configuration for the HTTP entrypoints.
//!
//! The semantics mirror the TypeScript composition root: a `.env` file is
//! loaded without overriding real environment variables, an absent or empty
//! `DATABASE_URL` falls back to the development database, and an absent or
//! empty `PORT` falls back to 4747. WebAuthn, cookie, and webhook settings are
//! deliberately not parsed at B0.

use std::env;
use std::ffi::OsStr;

/// The database used when `DATABASE_URL` is unset or empty.
pub const DEFAULT_DATABASE_URL: &str = "postgres://curved:curved@127.0.0.1:55432/curved";

/// The port used when `PORT` is unset or empty.
pub const DEFAULT_PORT: u16 = 4747;

/// The process environment the server and healthcheck read.
#[derive(Debug, Clone)]
pub struct Config {
    /// Postgres connection string; never empty.
    pub database_url: String,
    /// The listening port, already validated.
    pub port: u16,
    /// `CURVED_UI_TOKEN` exactly as given; empty means unconfigured.
    pub ui_token: String,
    /// True when `CURVED_REQUEST_LOG` is exactly `1`.
    pub request_log: bool,
}

impl Config {
    /// Loads `.env` and then reads the environment.
    ///
    /// An invalid `PORT` returns the TypeScript error message verbatim; the
    /// caller decides how to prefix and print it.
    pub fn from_env() -> Result<Self, String> {
        let _ = dotenvy::dotenv();
        Ok(Self {
            database_url: read_database_url(),
            port: read_port()?,
            ui_token: env::var_os("CURVED_UI_TOKEN")
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default(),
            request_log: env::var_os("CURVED_REQUEST_LOG").as_deref() == Some(OsStr::new("1")),
        })
    }
}

/// `DATABASE_URL`, with an empty value treated as unset like `env.X || default`.
fn read_database_url() -> String {
    env::var_os("DATABASE_URL")
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_DATABASE_URL.to_owned())
}

/// Node treats an absent or empty `PORT` as the default and rejects anything
/// that is not an integer between 1 and 65535.
fn read_port() -> Result<u16, String> {
    let Some(raw) = env::var_os("PORT") else {
        return Ok(DEFAULT_PORT);
    };
    let raw = raw.to_string_lossy();
    if raw.is_empty() {
        return Ok(DEFAULT_PORT);
    }

    raw.trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| format!("PORT must be an integer between 1 and 65535, got \"{raw}\""))
}
