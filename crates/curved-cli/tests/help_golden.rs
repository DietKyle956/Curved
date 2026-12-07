//! Replays the frozen help cases from `test/parity/golden/cli.json` through
//! the pure help renderer.
//!
//! The golden file stores the exact stdout of every `<path> --help` and
//! `help <path>` invocation, captured from the TypeScript CLI. This test does
//! not re-run the binary: it emulates the dispatch in `crate::main` (strip
//! `--json`, resolve the longest catalog prefix, ignore trailing tokens after
//! a leaf) and compares the rendered text byte for byte. Steps that resolve to
//! a usage error instead of a command are skipped; they are covered by the
//! resolution tests elsewhere.

use std::path::PathBuf;

use serde_json::Value;

use curved_cli::help;

fn golden() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test/parity/golden/cli.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn case<'a>(golden: &'a Value, id: &str) -> &'a Value {
    golden
        .as_array()
        .into_iter()
        .flatten()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("golden case {id:?} exists"))
}

fn steps<'a>(golden: &'a Value, id: &str) -> &'a [Value] {
    case(golden, id)["steps"]
        .as_array()
        .expect("case steps are an array")
}

fn argv(step: &Value) -> Vec<String> {
    step["argv"]
        .as_array()
        .expect("step argv is an array")
        .iter()
        .map(|argument| {
            argument
                .as_str()
                .expect("step argv entries are strings")
                .to_owned()
        })
        .collect()
}

/// Emulates the help branch of `crate::main`, returning the text it prints.
///
/// `None` means the invocation is not a help request or resolves to a usage
/// error (unknown command, unknown subcommand), which these golden cases do not
/// pin to a rendered help block. Extra tokens after a resolved leaf are
/// ignored, matching `print_requested_help`.
fn resolve_help(argv: &[String]) -> Option<String> {
    let args: Vec<&str> = argv
        .iter()
        .map(String::as_str)
        .filter(|argument| *argument != "--json")
        .collect();

    let tokens: Vec<&str> = if args
        .iter()
        .any(|argument| *argument == "--help" || *argument == "-h")
    {
        args.into_iter()
            .filter(|argument| *argument != "--help" && *argument != "-h")
            .collect()
    } else if args.first() == Some(&"help") {
        args[1..].to_vec()
    } else {
        return None;
    };

    let mut path: Vec<&str> = Vec::new();
    for token in &tokens {
        let mut candidate = path.clone();
        candidate.push(token);
        if help::find_command(&candidate).is_none() {
            break;
        }
        path = candidate;
    }

    if path.is_empty() {
        if tokens.is_empty() {
            return Some(help::render_usage());
        }
        return None;
    }

    let command = help::find_command(&path).expect("longest path resolves to a command");
    if tokens.get(path.len()).is_some() && help::has_subcommands(&path) {
        return None;
    }
    Some(help::render_command_help(command))
}

fn assert_help_case(golden: &Value, id: &str) {
    let mut replayed = 0;
    for step in steps(golden, id) {
        let argv = argv(step);
        let Some(rendered) = resolve_help(&argv) else {
            // The only skipped steps are usage errors: no rendered help and a
            // non-zero exit. If the catalog loses a command, its step would
            // land here with golden stdout, and this fails instead of silently
            // dropping coverage.
            assert_eq!(
                step["stdout"].as_str(),
                Some(""),
                "argv {argv:?} skipped but golden has stdout"
            );
            assert_ne!(
                step["exit"].as_i64(),
                Some(0),
                "argv {argv:?} skipped but golden exits 0"
            );
            continue;
        };
        replayed += 1;
        assert_eq!(
            step["exit"].as_i64(),
            Some(0),
            "argv {argv:?} exit code in golden case {id:?}"
        );
        assert_eq!(
            step["stderr"].as_str(),
            Some(""),
            "argv {argv:?} stderr in golden case {id:?}"
        );
        assert_eq!(
            Some(rendered.as_str()),
            step["stdout"].as_str(),
            "argv {argv:?} help text in golden case {id:?}"
        );
    }
    assert!(replayed > 0, "golden case {id:?} replayed no steps");
}

#[test]
fn every_help_invocation_matches_the_frozen_golden() {
    let golden = golden();
    assert_help_case(&golden, "help");
    assert_help_case(&golden, "help-resolution");
}

#[test]
fn root_help_is_the_usage_block() {
    let golden = golden();
    let root = steps(&golden, "help")
        .iter()
        .find(|step| argv(step) == ["--help".to_string()])
        .expect("golden help case has a bare --help step");
    assert_eq!(
        Some(help::render_usage().as_str()),
        root["stdout"].as_str(),
        "bare --help prints render_usage()"
    );
}

#[test]
fn usage_block_has_a_single_trailing_newline_and_names_the_agent_token() {
    let usage = help::render_usage();
    assert!(
        usage.starts_with("Usage: curved <command> [options]\n"),
        "usage block starts with the top-level synopsis"
    );
    assert!(usage.ends_with('\n'), "usage block ends with a newline");
    assert!(
        !usage.ends_with("\n\n"),
        "usage block ends with exactly one newline"
    );
    assert!(
        usage.contains("CURVED_AGENT_TOKEN"),
        "usage block documents the agent token variable"
    );
}
