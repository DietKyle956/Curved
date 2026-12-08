//! `issue comment` command. Ported from `parseIssueCommentArgs` and the
//! `comment` branch of `runIssueCommand` in the retired TypeScript CLI.
//!
//! Entry point: [`run`] takes the words after `issue comment` and returns
//! `CliResult<()>`, matching every other command module. The module owns a
//! single subcommand, so no subcommand parameter is needed.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::comments::{CommentInput, comment_on_issue};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

#[derive(Debug, Default)]
struct IssueCommentFlags {
    actor: Option<String>,
    agent: Option<String>,
    body_file: Option<String>,
    as_agent: bool,
}

/// Splits `issue comment` arguments into positionals and known options.
/// Options may precede or follow positionals and the last occurrence wins. A
/// value option consumes the next token unconditionally, so a value may start
/// with `--`. There is deliberately no `--flag=value` form.
fn parse_issue_comment_args(rest: &[String]) -> CliResult<(Vec<String>, IssueCommentFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueCommentFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--as-agent" {
            flags.as_agent = true;
            index += 1;
            continue;
        }
        if matches!(arg, "--actor" | "--agent" | "--body-file") {
            let Some(value) = rest.get(index + 1) else {
                if arg == "--body-file" {
                    return Err(CliError::Usage("--body-file requires a path".to_string()));
                }
                return Err(CliError::Usage(format!("{arg} requires a value")));
            };
            index += 1;
            match arg {
                "--actor" => flags.actor = Some(value.clone()),
                "--agent" => flags.agent = Some(value.clone()),
                _ => flags.body_file = Some(value.clone()),
            }
            index += 1;
            continue;
        }
        if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        }
        positionals.push(arg.to_string());
        index += 1;
    }

    if flags.as_agent && (flags.actor.is_some() || flags.agent.is_some()) {
        return Err(CliError::Usage(
            "--as-agent cannot be combined with --actor or --agent".to_string(),
        ));
    }

    Ok((positionals, flags))
}

/// Reads a comment body from a file. Invalid UTF-8 is replaced, matching the
/// Node oracle's `readFileSync(path, "utf8")`.
fn read_comment_body_file(path: &str) -> CliResult<String> {
    std::fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|error| CliError::Usage(format!("cannot read --body-file {path}: {error}")))
}

pub fn run(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (positionals, flags) = parse_issue_comment_args(rest)?;
    let Some((key, words)) = positionals.split_first() else {
        return Err(CliError::Usage(
            "issue comment requires <KEY> <body...> or <KEY> --body-file <path>".to_string(),
        ));
    };
    let body = match flags.body_file.as_deref() {
        Some(path) => {
            if !words.is_empty() {
                return Err(CliError::Usage(
                    "issue comment accepts a body or --body-file, not both".to_string(),
                ));
            }
            read_comment_body_file(path)?
        }
        None => {
            if words.is_empty() {
                return Err(CliError::Usage("issue comment requires a body".to_string()));
            }
            words.join(" ")
        }
    };
    // The token is read only for `--as-agent`; an explicit `--actor agent
    // --agent <name>` authenticates by name alone.
    let (actor, agent) = if flags.as_agent {
        let token = deps.require_agent_token()?;
        let store = deps.ports.reader();
        let agent = runtime.block_on(authenticate_agent(store.as_ref(), token))?;
        (Some("agent".to_string()), Some(agent.name))
    } else {
        (flags.actor, flags.agent)
    };
    let event = runtime.block_on(comment_on_issue(
        deps.ports,
        CommentInput {
            key: key.clone(),
            body,
            actor,
            agent,
        },
    ))?;
    if json {
        output::print_json(&event)?;
    } else {
        output::write_stdout(&format!("commented on {key} as {}\n", event.actor_type))?;
    }
    Ok(())
}
