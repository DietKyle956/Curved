//! `curved` binary: argv dispatch only.
//!
//! The six reserved words are matched before any CLI parsing so `mcp` keeps
//! stdio clean and `--help` still reaches the CLI once it exists.

use std::env;
use std::ffi::OsStr;
use std::process::ExitCode;

use curved_composition::{mcp, migrate, run_cli, run_healthcheck, run_hmac, serve, version_line};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    let Some(command) = args.get(1) else {
        return run_cli(&[]);
    };

    let command = command.as_os_str();

    // A help request belongs to the CLI's help renderer even when the first
    // word is a reserved subcommand, so `curved migrate --help` prints the
    // frozen help instead of migrating.
    let help_requested = command == OsStr::new("help")
        || args
            .iter()
            .skip(1)
            .any(|argument| argument == OsStr::new("--help") || argument == OsStr::new("-h"));
    if help_requested {
        return run_cli(&args[1..]);
    }

    if command == OsStr::new("version") {
        println!("{}", version_line());
        ExitCode::SUCCESS
    } else if command == OsStr::new("hmac") {
        run_hmac(&args[2..])
    } else if command == OsStr::new("healthcheck") {
        run_healthcheck()
    } else if command == OsStr::new("serve") {
        serve::run()
    } else if command == OsStr::new("migrate") {
        migrate::run(&args[2..])
    } else if command == OsStr::new("mcp") {
        mcp::run()
    } else {
        run_cli(&args[1..])
    }
}
