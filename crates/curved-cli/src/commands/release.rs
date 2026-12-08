//! `release` command. Ported from the `release` handler in the retired TypeScript CLI.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::queue::{ReleaseClaimInput, release_claim};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// Returns the authenticated agent's claimed issue to the ready backlog.
///
/// Exactly one `KEY` positional is accepted; any `--` token is an unknown
/// option. The agent token is required on every path, matching the Node
/// oracle's `withAgent` wrapper.
pub fn run(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let mut positionals = Vec::new();
    for arg in rest {
        if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        }
        positionals.push(arg.as_str());
    }

    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage("release requires <KEY>".to_string()));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "release accepts exactly one KEY argument".to_string(),
        ));
    }

    let token = deps.require_agent_token()?;
    let store = deps.ports.reader();
    let agent = runtime.block_on(authenticate_agent(store.as_ref(), token))?;
    let issue = runtime.block_on(release_claim(
        deps.ports,
        ReleaseClaimInput {
            key: (*key).to_owned(),
            agent: agent.name,
        },
    ))?;

    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("released {}\n", issue.key))?;
    }
    Ok(())
}
