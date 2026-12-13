//! `issue spec` and `issue unspec`, ported from the `spec`/`unspec` branch of
//! `runIssueCommand` in the retired TypeScript CLI.
//!
//! Entry points:
//!
//! - `run_spec(rest, json, deps, runtime)` marks an issue as a spec.
//! - `run_unspec(rest, json, deps, runtime)` unmarks it.
//!
//! Both take the raw words after the subcommand, so a leading `--token` is an
//! unknown option rather than a positional. They share one parser and call
//! `update_issue` with `spec: Some(true|false)` and no actor, which is the
//! human path.

use curved_application::use_cases::issues::{UpdateIssueInput, update_issue};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// Marks `KEY` as a spec. A backlog issue moves to todo in the same
/// transaction; in-review issues are rejected by the service.
pub fn run_spec(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    run(rest, json, deps, runtime, true)
}

/// Unmarks `KEY` as a spec, leaving its status untouched.
pub fn run_unspec(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    run(rest, json, deps, runtime, false)
}

/// Shared body: both subcommands accept exactly one KEY and no options.
fn run(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
    is_spec: bool,
) -> CliResult<()> {
    let subcommand = if is_spec { "spec" } else { "unspec" };
    let Some((key, extra)) = rest.split_first() else {
        return Err(CliError::Usage(format!(
            "issue {subcommand} requires <KEY>"
        )));
    };
    if key.starts_with("--") {
        return Err(CliError::Usage(format!("unknown option \"{key}\"")));
    }
    if !extra.is_empty() {
        return Err(CliError::Usage(format!(
            "issue {subcommand} accepts exactly one KEY argument"
        )));
    }

    let issue = runtime.block_on(update_issue(
        deps.ports,
        UpdateIssueInput {
            key: key.clone(),
            title: None,
            description: None,
            priority: None,
            spec: Some(is_spec),
            feature: None,
            actor: None,
            agent: None,
        },
    ))?;

    if json {
        output::print_json(&issue)?;
    } else if is_spec {
        output::write_stdout(&format!("marked {} as a spec\n", issue.key))?;
    } else {
        output::write_stdout(&format!("unmarked {} as a spec\n", issue.key))?;
    }
    Ok(())
}
