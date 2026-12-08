//! `review` command. Ported from the `review` handler in the retired TypeScript CLI.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::queue::{SubmitForReviewInput, submit_for_review};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// Submits the authenticated agent's claimed issue for review.
///
/// The key and the summary words are plain positionals; any `--` token is an
/// unknown option. At least one summary word is required, and the words join
/// with one space before the service trims and validates them.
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

    let Some((key, words)) = positionals.split_first() else {
        return Err(CliError::Usage(
            "review requires <KEY> <summary...>".to_string(),
        ));
    };
    if words.is_empty() {
        return Err(CliError::Usage(
            "review requires <KEY> <summary...>".to_string(),
        ));
    }
    let summary = words.join(" ");

    let token = deps.require_agent_token()?;
    let store = deps.ports.reader();
    let agent = runtime.block_on(authenticate_agent(store.as_ref(), token))?;
    let issue = runtime.block_on(submit_for_review(
        deps.ports,
        SubmitForReviewInput {
            key: (*key).to_owned(),
            agent: agent.name,
            summary,
        },
    ))?;

    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("submitted {} for review\n", issue.key))?;
    }
    Ok(())
}
