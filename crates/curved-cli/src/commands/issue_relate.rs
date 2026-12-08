//! `issue relate` and `issue unrelate`. Ported from `parseIssueRelateArgs` and
//! the shared relate/unrelate dispatch block in the retired TypeScript CLI.
//!
//! Entry points: [`run_relate`] and [`run_unrelate`], both
//! `(rest, json, deps, runtime) -> CliResult<()>`.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::relations::{
    AddRelationInput, RemoveRelationInput, add_relation, remove_relation,
};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

#[derive(Debug, Default)]
struct RelateFlags {
    actor: Option<String>,
    agent: Option<String>,
    as_agent: bool,
}

/// Splits relate/unrelate arguments into positionals and known options. Options
/// may appear before or after positionals and the last occurrence wins. A value
/// option consumes the next token unconditionally, so a value may start with
/// `--`. There is deliberately no `--flag=value` form.
fn parse_issue_relate_args(rest: &[String]) -> CliResult<(Vec<String>, RelateFlags)> {
    let mut positionals = Vec::new();
    let mut flags = RelateFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--as-agent" {
            flags.as_agent = true;
        } else if arg == "--actor" || arg == "--agent" {
            let Some(value) = rest.get(index + 1) else {
                return Err(CliError::Usage(format!("{arg} requires a value")));
            };
            index += 1;
            if arg == "--actor" {
                flags.actor = Some(value.to_string());
            } else {
                flags.agent = Some(value.to_string());
            }
        } else if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        } else {
            positionals.push(arg.to_string());
        }
        index += 1;
    }

    if flags.as_agent && (flags.actor.is_some() || flags.agent.is_some()) {
        return Err(CliError::Usage(
            "--as-agent cannot be combined with --actor or --agent".to_string(),
        ));
    }

    Ok((positionals, flags))
}

/// Shared body of `issue relate` and `issue unrelate`; `relate` selects the
/// application use case and the human verb.
fn run(
    relate: bool,
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let subcommand = if relate { "relate" } else { "unrelate" };
    let (positionals, flags) = parse_issue_relate_args(rest)?;

    let [blocked, blocking, extra @ ..] = positionals.as_slice() else {
        return Err(CliError::Usage(format!(
            "issue {subcommand} requires <BLOCKED> <BLOCKING>"
        )));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(format!(
            "issue {subcommand} accepts exactly <BLOCKED> <BLOCKING>"
        )));
    }

    // `--as-agent` authenticates before the relation change, mirroring
    // `withAgent` in the Node CLI; positional and flag errors win first.
    let (actor, agent) = if flags.as_agent {
        let token = deps.require_agent_token()?;
        let agent_name = {
            let store = deps.ports.reader();
            runtime
                .block_on(authenticate_agent(store.as_ref(), token))?
                .name
        };
        (Some("agent".to_string()), Some(agent_name))
    } else {
        (flags.actor, flags.agent)
    };

    let issue = if relate {
        runtime.block_on(add_relation(
            deps.ports,
            AddRelationInput {
                blocked: blocked.to_string(),
                blocking: blocking.to_string(),
                actor,
                agent,
            },
        ))?
    } else {
        runtime.block_on(remove_relation(
            deps.ports,
            RemoveRelationInput {
                blocked: blocked.to_string(),
                blocking: blocking.to_string(),
                actor,
                agent,
            },
        ))?
    };

    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!(
            "{} relation: {} blocks {}\n",
            if relate { "added" } else { "removed" },
            blocking,
            blocked,
        ))?;
    }
    Ok(())
}

/// `issue relate <BLOCKED> <BLOCKING>`: records that `BLOCKING` blocks
/// `BLOCKED`. Idempotent; duplicate adds exit 0 without a second event.
pub fn run_relate(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    run(true, rest, json, deps, runtime)
}

/// `issue unrelate <BLOCKED> <BLOCKING>`: removes the edge where `BLOCKING`
/// blocks `BLOCKED`. Idempotent; missing edges exit 0 without an event.
pub fn run_unrelate(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    run(false, rest, json, deps, runtime)
}
