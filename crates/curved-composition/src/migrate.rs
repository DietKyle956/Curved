//! `curved migrate`: applies pending migrations and reports what changed.
//!
//! Builds its own runtime because the reserved subcommand does not depend on
//! the HTTP server stack. `DATABASE_URL` wins over `.env`, which is loaded
//! without overriding real environment variables.

use std::env;
use std::ffi::OsString;
use std::process::ExitCode;

use curved_postgres::migrate::{format_applied, run_embedded};

const DEFAULT_DATABASE_URL: &str = "postgres://curved:curved@127.0.0.1:55432/curved";

/// Runs the embedded migrations and prints the contract output.
pub fn run(args: &[OsString]) -> ExitCode {
    let json = args.iter().any(|argument| argument == "--json");
    let _ = dotenvy::dotenv();
    let database_url = env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DATABASE_URL.to_owned());

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("curved migrate: could not start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(run_embedded(&database_url)) {
        Ok(applied) => {
            if json {
                print!("{}", json_array(&applied));
            } else {
                print!("{}", format_applied(&applied));
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// `JSON.stringify(applied, null, 2)` formatting without a serde dependency.
fn json_array(values: &[String]) -> String {
    if values.is_empty() {
        return String::from("[]\n");
    }

    let mut output = String::from("[\n");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            output.push_str(",\n");
        }
        output.push_str("  \"");
        push_json_escaped(&mut output, value);
        output.push('"');
    }
    output.push_str("\n]\n");
    output
}

fn push_json_escaped(output: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            control if (control as u32) < 0x20 => {
                output.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => output.push(other),
        }
    }
}
