//! `claim` command. Ported from the `claim` handler in the retired TypeScript CLI.

use curved_application::use_cases::queue::ClaimNextOptions;

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// Claims the next ready issue for the authenticated agent.
///
/// At most one `PROJECT` positional is accepted; any `--` token is an unknown
/// option. The agent token is required on every path, matching the Node
/// oracle's `withAgent` wrapper.
pub fn run(rest: &[String], json: bool, deps: &CliDeps<'_>) -> CliResult<()> {
    let mut positionals = Vec::new();
    for arg in rest {
        if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        }
        positionals.push(arg);
    }

    let project = match positionals.as_slice() {
        [] => None,
        [project] => Some(project.to_string()),
        _ => {
            return Err(CliError::Usage(
                "claim accepts at most one PROJECT argument".to_string(),
            ));
        }
    };

    deps.require_agent_token()?;
    let agent = deps.backend.authenticate_agent()?;
    let issue = deps
        .backend
        .claim_next(&ClaimNextOptions { project }, &agent)?;

    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("claimed {}\n", issue.key))?;
    }
    Ok(())
}
