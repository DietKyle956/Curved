//! `agent` command group. Ported from the `agent` branch of `runCli` in
//! the retired TypeScript CLI.

use curved_application::use_cases::agents::create_agent;
use curved_domain::CreatedAgent;

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// The flat `agent add` JSON payload. The domain's [`CreatedAgent`] nests
/// `agent`, but the oracle spreads it and appends `token`, so the wire shape is
/// a single object whose field order this struct controls.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AddedAgent {
    id: i32,
    name: String,
    created_at: String,
    token: String,
}

impl From<CreatedAgent> for AddedAgent {
    fn from(created: CreatedAgent) -> Self {
        AddedAgent {
            id: created.agent.id,
            name: created.agent.name,
            created_at: created.agent.created_at,
            token: created.token,
        }
    }
}

/// Collects the single positional name for `agent add`. Every option-looking
/// argument is rejected; there are no flags of its own.
fn parse_agent_add_args(rest: &[String]) -> CliResult<String> {
    let mut positionals = Vec::new();
    for arg in rest {
        if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        }
        positionals.push(arg.clone());
    }

    let mut positionals = positionals.into_iter();
    let Some(name) = positionals.next() else {
        return Err(CliError::Usage("agent add requires <name>".to_string()));
    };
    if positionals.next().is_some() {
        return Err(CliError::Usage(
            "agent add requires exactly one name".to_string(),
        ));
    }
    Ok(name)
}

pub fn run(
    subcommand: Option<&str>,
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    if subcommand == Some("add") {
        let name = parse_agent_add_args(rest)?;
        // Creating an agent never needs a token of its own.
        let store = deps.ports.reader();
        let created = runtime.block_on(create_agent(store.as_ref(), &name))?;
        if json {
            output::print_json(&AddedAgent::from(created))?;
        } else {
            output::write_stdout(&format!(
                "created agent {}\ntoken: {}\n",
                created.agent.name, created.token
            ))?;
        }
        return Ok(());
    }

    Err(CliError::Usage(match subcommand {
        None => "agent requires a subcommand (add)".to_string(),
        Some(other) => format!("unknown agent subcommand \"{other}\""),
    }))
}
