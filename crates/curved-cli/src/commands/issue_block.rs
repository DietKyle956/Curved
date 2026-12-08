//! `issue block` and `issue unblock`, ported from `runIssueCommand` and
//! `parseIssueBlockArgs`/`parseIssueUnblockArgs` in the retired TypeScript CLI.
//!
//! Entry points (the orchestrator dispatches one per subcommand):
//! - `run_block(rest, json, deps, runtime)` for `issue block`
//! - `run_unblock(rest, json, deps, runtime)` for `issue unblock`
//!
//! `block` has no options and always acts as the agent behind
//! `CURVED_AGENT_TOKEN`; `unblock` accepts `--actor`/`--agent` and acts as a
//! human unless an actor is supplied. Node's validation order is preserved:
//! argument shape first, then the token check.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::blocking::{
    BlockIssueInput, UnblockIssueInput, block_issue, unblock_issue,
};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// Rejects any leading `--` token; everything else is a positional. Node has
/// no options for `issue block`, so even `--help` never reaches this module.
fn parse_issue_block_args(rest: &[String]) -> CliResult<Vec<String>> {
    let mut positionals = Vec::new();
    for arg in rest {
        if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        }
        positionals.push(arg.clone());
    }
    Ok(positionals)
}

/// The optional actor override for `issue unblock`. A value option consumes the
/// next token unconditionally and the last occurrence wins.
#[derive(Debug, Default)]
struct IssueUnblockFlags {
    actor: Option<String>,
    agent: Option<String>,
}

/// Splits `issue unblock` arguments into positionals and known options,
/// mirroring `parseIssueUnblockArgs`.
fn parse_issue_unblock_args(rest: &[String]) -> CliResult<(Vec<String>, IssueUnblockFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueUnblockFlags::default();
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

/// `issue block <KEY> <reason...>`: the token is required and checked only
/// after the argument-shape checks, exactly like Node's `withAgent` call.
pub fn run_block(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let positionals = parse_issue_block_args(rest)?;
    let Some((key, words)) = positionals.split_first() else {
        return Err(CliError::Usage(
            "issue block requires <KEY> <reason...>".to_string(),
        ));
    };
    if words.is_empty() {
        return Err(CliError::Usage("issue block requires a reason".to_string()));
    }
    let reason = words.join(" ");

    let token = deps.require_agent_token()?;
    let store = deps.ports.reader();
    let agent = runtime
        .block_on(authenticate_agent(store.as_ref(), token))?
        .name;
    let issue = runtime.block_on(block_issue(
        deps.ports,
        BlockIssueInput {
            key: key.clone(),
            agent,
            reason,
        },
    ))?;

    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("blocked {}\n", issue.key))?;
    }
    Ok(())
}

/// `issue unblock <KEY> [--actor <actor>] [--agent <name>]`. There is no token
/// check: the default actor is human, and the service rejects agent, git, and
/// system actors with `forbidden_transition`.
pub fn run_unblock(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (positionals, flags) = parse_issue_unblock_args(rest)?;
    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage("issue unblock requires <KEY>".to_string()));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "issue unblock accepts exactly one KEY argument".to_string(),
        ));
    }

    let issue = runtime.block_on(unblock_issue(
        deps.ports,
        UnblockIssueInput {
            key: key.clone(),
            actor: flags.actor,
            agent: flags.agent,
        },
    ))?;

    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("unblocked {}\n", issue.key))?;
    }
    Ok(())
}
