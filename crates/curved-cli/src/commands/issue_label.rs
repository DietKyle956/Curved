//! `issue label`: replace an issue's label set. Ported from
//! `parseIssueLabelArgs` and the `label` branch of `runIssueCommand` in
//! `src/adapters/cli/cli.ts`.
//!
//! The module owns one subcommand, so it exposes exactly one entry point:
//!
//! ```ignore
//! pub fn run(rest, json, deps, runtime) -> CliResult<()>
//! ```
//!
//! Arguments are `<KEY> [labels...]` plus `--actor <value>` and
//! `--agent <value>`. Every remaining positional after the key is a label;
//! replacement semantics (project scoping, first-use creation, and the single
//! `labels` event) belong to the application use case.

use curved_application::use_cases::labels::{SetIssueLabelsInput, set_issue_labels};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// The two positional-free options `issue label` understands.
#[derive(Debug, Default)]
struct IssueLabelFlags {
    actor: Option<String>,
    agent: Option<String>,
}

/// Splits `issue label` arguments into positionals and known options. Options
/// may appear before or after positionals and the last occurrence wins. A value
/// option consumes the next token unconditionally, so a value may start with
/// `--`. There is deliberately no `--flag=value` form.
fn parse_issue_label_args(rest: &[String]) -> CliResult<(Vec<String>, IssueLabelFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueLabelFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--actor" | "--agent" => {
                let Some(value) = rest.get(index + 1) else {
                    return Err(CliError::Usage(format!("{arg} requires a value")));
                };
                index += 1;
                if arg == "--actor" {
                    flags.actor = Some(value.clone());
                } else {
                    flags.agent = Some(value.clone());
                }
            }
            other if other.starts_with("--") => {
                return Err(CliError::Usage(format!("unknown option \"{other}\"")));
            }
            other => positionals.push(other.to_string()),
        }
        index += 1;
    }

    Ok((positionals, flags))
}

/// Replaces the issue's label set with the positional labels and prints the
/// resulting issue. Endless positionals are labels, so only a missing key is a
/// usage error.
pub fn run(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (positionals, flags) = parse_issue_label_args(rest)?;
    let Some((key, labels)) = positionals.split_first() else {
        return Err(CliError::Usage("issue label requires <KEY>".to_string()));
    };
    let input = SetIssueLabelsInput {
        key: key.clone(),
        labels: labels.to_vec(),
        actor: flags.actor,
        agent: flags.agent,
    };
    let issue = runtime.block_on(set_issue_labels(deps.ports, input))?;
    if json {
        output::print_json(&issue)?;
    } else {
        let joined = if issue.labels.is_empty() {
            "-".to_string()
        } else {
            issue.labels.join(", ")
        };
        output::write_stdout(&format!("set labels on {}: {}\n", issue.key, joined))?;
    }
    Ok(())
}
