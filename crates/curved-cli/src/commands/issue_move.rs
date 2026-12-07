//! `issue move`: move an issue to another status. Ported from
//! `parseIssueMoveArgs` and the `move` branch of `runIssueCommand` in
//! `src/adapters/cli/cli.ts`.
//!
//! The module owns one subcommand, so it exposes exactly one entry point:
//!
//! ```ignore
//! pub fn run(rest, json, deps, runtime) -> CliResult<()>
//! ```
//!
//! Arguments are `<KEY> <status>` plus the value options `--body <value>`,
//! `--actor <value>`, and `--agent <value>`. There is no `--as-agent`; agent
//! moves name the identity with `--actor agent --agent <name>` and do not read
//! `CURVED_AGENT_TOKEN`. Edge legality, actor authority, the claim fence, and
//! the optional `--body` status event all belong to the application use case.

use curved_application::use_cases::issues::{MoveIssueInput, move_issue};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// The value options `issue move` understands.
#[derive(Debug, Default)]
struct IssueMoveFlags {
    body: Option<String>,
    actor: Option<String>,
    agent: Option<String>,
}

/// Splits `issue move` arguments into positionals and known options. Options
/// may appear before or after positionals and the last occurrence wins. A value
/// option consumes the next token unconditionally, so a value may start with
/// `--`. There is deliberately no `--flag=value` form.
fn parse_issue_move_args(rest: &[String]) -> CliResult<(Vec<String>, IssueMoveFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueMoveFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--body" | "--actor" | "--agent" => {
                let Some(value) = rest.get(index + 1) else {
                    return Err(CliError::Usage(format!("{arg} requires a value")));
                };
                index += 1;
                match arg {
                    "--body" => flags.body = Some(value.clone()),
                    "--actor" => flags.actor = Some(value.clone()),
                    _ => flags.agent = Some(value.clone()),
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

/// Moves the issue to the requested status and prints the resulting issue. The
/// status is passed through raw: the use case validates it, enforces the legal
/// edge graph for the actor, applies claim side effects, and appends the
/// optional `--body` event.
pub fn run(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (positionals, flags) = parse_issue_move_args(rest)?;
    let [key, status, extra @ ..] = positionals.as_slice() else {
        return Err(CliError::Usage(
            "issue move requires <KEY> <status>".to_string(),
        ));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "issue move requires exactly <KEY> <status>".to_string(),
        ));
    }
    let input = MoveIssueInput {
        key: key.clone(),
        to: status.clone(),
        actor: flags.actor,
        agent: flags.agent,
        body: flags.body,
    };
    let issue = runtime.block_on(move_issue(deps.ports, input))?;
    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("moved {} to {}\n", issue.key, issue.status))?;
    }
    Ok(())
}
