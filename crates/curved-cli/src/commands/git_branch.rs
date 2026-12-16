//! `git-branch` command. Ported from the `git-branch` handler in
//! the retired TypeScript CLI.

use curved_domain::branch_name_for_issue;

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// The JSON payload: the canonical key first, then the branch name.
#[derive(serde::Serialize)]
struct GitBranchJson<'a> {
    key: &'a str,
    branch: &'a str,
}

pub fn run(rest: &[String], json: bool, deps: &CliDeps<'_>) -> CliResult<()> {
    let mut positionals = Vec::new();
    for arg in rest {
        if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        }
        positionals.push(arg.as_str());
    }
    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage("git-branch requires <KEY>".to_owned()));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "git-branch accepts exactly one KEY argument".to_owned(),
        ));
    }

    let issue = deps.backend.get_issue_for_branch(key)?;
    let branch = branch_name_for_issue(&issue.key, &issue.title)
        .map_err(curved_application::AppError::from)?;
    if json {
        output::print_json(&GitBranchJson {
            key: &issue.key,
            branch: &branch,
        })
    } else {
        output::write_stdout(&format!("{branch}\n"))
    }
}
