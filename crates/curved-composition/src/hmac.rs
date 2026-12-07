//! `curved hmac`: signs the message read from stdin with the webhook secret
//! from the environment.
//!
//! The message travels on stdin and the secret in `GITHUB_WEBHOOK_SECRET`, so
//! neither appears on argv.

use std::env;
use std::ffi::OsString;
use std::io::{self, Read};
use std::process::ExitCode;

const SECRET_ENV: &str = "GITHUB_WEBHOOK_SECRET";

/// Prints `sha256=<hex>` for the bytes on stdin, or a diagnostic on stderr.
pub fn run_hmac(args: &[OsString]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("curved hmac: unexpected argument");
        return ExitCode::from(2);
    }

    let secret = match env::var(SECRET_ENV) {
        Ok(secret) if !secret.trim().is_empty() => secret,
        _ => {
            eprintln!("curved hmac: {SECRET_ENV} is not set");
            return ExitCode::FAILURE;
        }
    };

    let mut message = Vec::new();
    if let Err(error) = io::stdin().read_to_end(&mut message) {
        eprintln!("curved hmac: could not read stdin: {error}");
        return ExitCode::FAILURE;
    }

    println!("{}", curved_github::signature(secret.as_bytes(), &message));
    ExitCode::SUCCESS
}
