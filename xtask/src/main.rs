//! Developer task runner for the Curved workspace.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod arch;
mod contract;

/// Subcommands supported by the task runner.
enum Command {
    Arch,
    Contract,
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os();
    let _program = arguments.next();

    let subcommand = match arguments.next() {
        Some(subcommand) => subcommand,
        None => return usage(),
    };

    let command = match subcommand.to_str() {
        Some("arch") => Command::Arch,
        Some("contract") => Command::Contract,
        _ => return usage(),
    };

    let mut manifest_path = default_manifest_path();
    let mut check = false;
    let rest: Vec<OsString> = arguments.collect();
    let mut index = 0;
    while index < rest.len() {
        let argument = rest[index].to_string_lossy();
        if &*argument == "--manifest-path" {
            match rest.get(index + 1) {
                Some(value) => {
                    manifest_path = PathBuf::from(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("error: --manifest-path requires a path");
                    return usage();
                }
            }
        } else if let Some(value) = argument.strip_prefix("--manifest-path=") {
            manifest_path = PathBuf::from(value.to_owned());
        } else if &*argument == "--check" {
            check = true;
        } else {
            eprintln!("error: unexpected argument `{argument}`");
            return usage();
        }
        index += 1;
    }

    match command {
        Command::Arch => {
            if check {
                eprintln!("error: `arch` does not accept `--check`");
                return usage();
            }
            arch::check(&manifest_path)
        }
        Command::Contract => contract::run(&manifest_path, check),
    }
}

fn default_manifest_path() -> PathBuf {
    let crate_directory = Path::new(env!("CARGO_MANIFEST_DIR"));
    match crate_directory.parent() {
        Some(workspace_root) => workspace_root.join("Cargo.toml"),
        None => crate_directory.join("Cargo.toml"),
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: xtask arch [--manifest-path <path>]");
    eprintln!("       xtask contract [--manifest-path <path>] [--check]");
    ExitCode::from(2)
}
