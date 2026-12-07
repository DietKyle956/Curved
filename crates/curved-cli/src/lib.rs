//! CLI surface for Curved: argument parsing, the static help source, command
//! dispatch, and table or JSON output.

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

pub mod commands;
pub mod deps;
pub mod error;
pub mod help;
pub mod output;

pub use deps::CliDeps;
pub use error::{CliError, CliResult};

/// Top-level commands the catalog knows but this slice does not implement yet.
const UNIMPLEMENTED_COMMANDS: [&str; 1] = ["migrate"];

/// Runs one CLI invocation, rendering errors to stderr and mapping them to the
/// contract's exit codes: 2 for usage, 1 for service and other failures.
pub fn run(args: &[OsString], deps: &CliDeps<'_>) -> ExitCode {
    let argv: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match main(&argv, deps) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let text = match &error {
                CliError::Usage(message) => {
                    format!("{message}\n\n{}", help::render_usage())
                }
                CliError::Service { code, message } => format!("{code}: {message}\n"),
                CliError::Other(message) => format!("{message}\n"),
            };
            let stderr = std::io::stderr();
            let mut lock = stderr.lock();
            let _ = lock.write_all(text.as_bytes());
            let _ = lock.flush();
            match error {
                CliError::Usage(_) => ExitCode::from(2),
                CliError::Service { .. } | CliError::Other(_) => ExitCode::from(1),
            }
        }
    }
}

/// Parses and dispatches an already-stringified argv.
fn main(argv: &[String], deps: &CliDeps<'_>) -> CliResult<()> {
    let json = argv.iter().any(|arg| arg == "--json");
    let args: Vec<String> = argv
        .iter()
        .filter(|arg| *arg != "--json")
        .cloned()
        .collect();

    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        let tokens: Vec<String> = args
            .into_iter()
            .filter(|arg| arg != "--help" && arg != "-h")
            .collect();
        return print_requested_help(&tokens);
    }

    let Some(command) = args.first() else {
        return Err(CliError::Usage("missing command".to_owned()));
    };

    if command == "help" {
        return print_requested_help(&args[1..]);
    }

    if command == "project" {
        let subcommand = args.get(1).map(String::as_str);
        let rest = args.get(2..).unwrap_or(&[]);
        return commands::projects::run(subcommand, rest, json, deps, deps.runtime);
    }

    if command == "feature" {
        let subcommand = args.get(1).map(String::as_str);
        let rest = args.get(2..).unwrap_or(&[]);
        return commands::features::run(subcommand, rest, json, deps, deps.runtime);
    }

    if command == "issue" {
        let subcommand = args.get(1).map(String::as_str);
        let rest = args.get(2..).unwrap_or(&[]);
        return commands::issues::run(subcommand, rest, json, deps, deps.runtime);
    }

    if command == "agent" {
        let subcommand = args.get(1).map(String::as_str);
        let rest = args.get(2..).unwrap_or(&[]);
        return commands::agents::run(subcommand, rest, json, deps, deps.runtime);
    }

    if command == "ready" {
        return commands::ready::run(&args[1..], json, deps, deps.runtime);
    }

    if command == "claim" {
        return commands::claim::run(&args[1..], json, deps, deps.runtime);
    }

    if command == "review" {
        return commands::review::run(&args[1..], json, deps, deps.runtime);
    }

    if command == "release" {
        return commands::release::run(&args[1..], json, deps, deps.runtime);
    }

    if command == "git-branch" {
        return commands::git_branch::run(&args[1..], json, deps, deps.runtime);
    }

    if UNIMPLEMENTED_COMMANDS.contains(&command.as_str()) {
        return Err(CliError::Other(
            "curved: the Rust CLI is not implemented yet".to_owned(),
        ));
    }

    Err(CliError::Usage(format!("unknown command \"{command}\"")))
}

/// The longest registered command path that prefixes `tokens`.
fn longest_command_path(tokens: &[String]) -> Vec<String> {
    let mut path: Vec<String> = Vec::new();
    for token in tokens {
        let mut candidate = path.clone();
        candidate.push(token.clone());
        let refs: Vec<&str> = candidate.iter().map(String::as_str).collect();
        if help::find_command(&refs).is_none() {
            break;
        }
        path = candidate;
    }
    path
}

/// Prints help for the deepest command in `tokens`; unknown commands still fail.
fn print_requested_help(tokens: &[String]) -> CliResult<()> {
    if tokens.is_empty() {
        return output::write_stdout(&help::render_usage());
    }

    let path = longest_command_path(tokens);
    if path.is_empty() {
        let first = tokens.first().map(String::as_str).unwrap_or("");
        return Err(CliError::Usage(format!("unknown command \"{first}\"")));
    }

    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    let command = help::find_command(&refs).expect("longest path resolves to a command");
    if let Some(next) = tokens.get(path.len())
        && help::has_subcommands(&refs)
    {
        return Err(CliError::Usage(format!(
            "unknown command \"{} {next}\"",
            path.join(" ")
        )));
    }

    output::write_stdout(&help::render_command_help(command))
}
