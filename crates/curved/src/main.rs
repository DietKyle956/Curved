//! `curved` binary: argv dispatch only.
//!
//! The six reserved words are matched before any CLI parsing so `mcp` keeps
//! stdio clean and `--help` still reaches the CLI once it exists.

use std::env;
use std::ffi::OsStr;
use std::process::ExitCode;

use curved_composition::{run_cli, run_healthcheck, run_hmac, run_unimplemented, version_line};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    let Some(command) = args.get(1) else {
        return run_cli(&[]);
    };

    let command = command.as_os_str();
    if command == OsStr::new("version") {
        println!("{}", version_line());
        ExitCode::SUCCESS
    } else if command == OsStr::new("hmac") {
        run_hmac(&args[2..])
    } else if command == OsStr::new("healthcheck") {
        run_healthcheck()
    } else if command == OsStr::new("serve") {
        run_unimplemented("serve")
    } else if command == OsStr::new("migrate") {
        run_unimplemented("migrate")
    } else if command == OsStr::new("mcp") {
        run_unimplemented("mcp")
    } else {
        run_cli(&args[1..])
    }
}
