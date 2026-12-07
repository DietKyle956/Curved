//! `curved` binary: argv dispatch only.
//!
//! The six reserved words are matched before any CLI parsing so `mcp` keeps
//! stdio clean and `--help` still reaches the CLI once it exists.

use std::env;
use std::ffi::{OsStr, OsString};
use std::process::ExitCode;

use curved_composition::{mcp, migrate, run_cli, run_healthcheck, run_hmac, serve, version_line};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();

    // The CLI strips every exact `--json` before dispatch, so a reserved word
    // may be preceded by one. Find the first token that is not `--json`; a bare
    // `--json` or an empty argv falls back to the CLI's own missing-command
    // handling so both surfaces agree.
    let Some(command_index) = args
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, argument)| argument.as_os_str() != OsStr::new("--json"))
        .map(|(index, _)| index)
    else {
        return run_cli(&args[1..]);
    };
    let command = args[command_index].as_os_str();
    let json = args
        .iter()
        .any(|argument| argument.as_os_str() == OsStr::new("--json"));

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
        run_hmac(&args[command_index + 1..])
    } else if command == OsStr::new("healthcheck") {
        run_healthcheck()
    } else if command == OsStr::new("serve") {
        serve::run()
    } else if command == OsStr::new("migrate") {
        // `migrate::run` reads `--json` from its own argv, so restore a leading
        // one that the global pre-scan would have stripped.
        let mut migrate_args: Vec<OsString> = Vec::new();
        if json {
            migrate_args.push(OsString::from("--json"));
        }
        migrate_args.extend(args[command_index + 1..].iter().cloned());
        migrate::run(&migrate_args)
    } else if command == OsStr::new("mcp") {
        mcp::run()
    } else {
        run_cli(&args[1..])
    }
}
