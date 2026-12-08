//! `ready` command. Ported from the `ready` handler in the retired TypeScript CLI.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::queue::{ListReadyOptions, ReadyQueue, list_ready};
use curved_domain::Issue;

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// The ready queue payload: `ready` fields first, then `busy`, so JSON key
/// order matches the Node oracle. `ReadyQueue` itself carries no `Serialize`
/// (the application crate is transport-agnostic).
#[derive(serde::Serialize)]
struct ReadyQueueJson<'a> {
    ready: &'a [Issue],
    busy: &'a [String],
}

/// Splits `ready` arguments into the optional project positional plus
/// `--human`. Options may appear before or after the positional and the last
/// occurrence wins. Any other `--` token is an unknown option.
fn parse_ready_args(rest: &[String]) -> CliResult<(Option<String>, bool)> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut human = false;

    for arg in rest {
        if arg == "--human" {
            human = true;
            continue;
        }
        if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        }
        positionals.push(arg.as_str());
    }

    let Some((project, extra)) = positionals.split_first() else {
        return Ok((None, human));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "ready accepts at most one PROJECT argument".to_owned(),
        ));
    }
    Ok((Some((*project).to_owned()), human))
}

pub fn run(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (project, human) = parse_ready_args(rest)?;
    let options = ListReadyOptions { project };
    let store = deps.ports.reader();

    // `--human` never reads the token; otherwise authenticate before the
    // project filter resolves, matching the oracle's `withAgent` order.
    let queue = if human {
        runtime.block_on(list_ready(store.as_ref(), &options, Some("human"), None))?
    } else {
        let token = deps.require_agent_token()?;
        let agent = runtime.block_on(authenticate_agent(store.as_ref(), token))?;
        runtime.block_on(list_ready(
            store.as_ref(),
            &options,
            Some("agent"),
            Some(agent.name.as_str()),
        ))?
    };

    if json {
        output::print_json(&ReadyQueueJson {
            ready: &queue.ready,
            busy: &queue.busy,
        })
    } else {
        render_human(&queue)
    }
}

/// The human table: one tab-separated row per ready issue (`key`, priority,
/// status, title), then the `busy:` line naming the reader's active claims or
/// `-` when idle or human.
fn render_human(queue: &ReadyQueue) -> CliResult<()> {
    let mut lines = String::new();
    for issue in &queue.ready {
        lines.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            issue.key, issue.priority, issue.status, issue.title
        ));
    }
    if queue.busy.is_empty() {
        lines.push_str("busy: -\n");
    } else {
        lines.push_str(&format!("busy: {}\n", queue.busy.join(", ")));
    }
    output::write_stdout(&lines)
}
