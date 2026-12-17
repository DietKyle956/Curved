//! `issue edit`: rename, re-describe, or reprioritize an issue. Ported from
//! `parseIssueEditArgs` and the `edit` branch of `runIssueCommand` in
//! the retired TypeScript CLI.
//!
//! Entry point: [`run`] with signature
//! `run(rest, json, deps) -> CliResult<()>`. The orchestrator dispatches
//! every `issue edit` invocation here; the subcommand is fixed, so no
//! subcommand argument is needed.

use curved_application::use_cases::issues::UpdateIssueInput;

use crate::commands::projects::{I64_UPPER, JsNumber, js_number, js_number_display};
use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

#[derive(Debug, Default)]
struct IssueEditFlags {
    title: Option<String>,
    description: Option<String>,
    priority: Option<String>,
    feature: Option<String>,
    parent: Option<String>,
    actor: Option<String>,
    agent: Option<String>,
}

/// Splits `issue edit` arguments into positionals and known options. Options
/// may appear before or after positionals and the last occurrence wins. A value
/// option consumes the next token unconditionally, so a value may start with
/// `--`. There is deliberately no `--flag=value` form.
fn parse_issue_edit_args(rest: &[String]) -> CliResult<(Vec<String>, IssueEditFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueEditFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--title" | "--description" | "--priority" | "--feature" | "--parent" | "--actor"
            | "--agent" => {
                let Some(value) = rest.get(index + 1) else {
                    return Err(CliError::Usage(format!("{arg} requires a value")));
                };
                index += 1;
                match arg {
                    "--title" => flags.title = Some(value.clone()),
                    "--description" => flags.description = Some(value.clone()),
                    "--priority" => flags.priority = Some(value.clone()),
                    "--feature" => flags.feature = Some(value.clone()),
                    "--parent" => flags.parent = Some(value.clone()),
                    "--actor" => flags.actor = Some(value.clone()),
                    _ => flags.agent = Some(value.clone()),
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

/// Parses an issue priority the way `Number(raw)` then `Number.isInteger` did,
/// printing invalid values with JavaScript's number formatting. Mirrors the
/// identical private helper in `issues.rs`; the module boundary keeps the
/// slices independent.
fn issue_priority(raw: &str) -> CliResult<i64> {
    let number = js_number(raw);
    let invalid = |display: String| CliError::Service {
        code: "validation".to_string(),
        message: format!("issue priority must be an integer between 1 and 4, got \"{display}\""),
    };
    match number {
        JsNumber::NaN => Err(invalid("NaN".to_string())),
        JsNumber::Infinity => Err(invalid("Infinity".to_string())),
        JsNumber::NegInfinity => Err(invalid("-Infinity".to_string())),
        JsNumber::Finite(value) => {
            // Node passes `Number(raw)` to the service, which validates the
            // range after the actor and field checks, so a representable
            // integer must go through. Values the wire type cannot carry
            // (fractions, specials, beyond i64) are rejected here because the
            // CLI is the only place that still has the JavaScript display.
            if value.fract() == 0.0 && (-I64_UPPER..I64_UPPER).contains(&value) {
                Ok(value as i64)
            } else {
                Err(invalid(js_number_display(value)))
            }
        }
    }
}

/// Parses a `--feature` reference: `F<n>`, a bare `<n>`, or `none`. The syntax
/// is the CLI's concern; the service validates the positive range.
fn issue_feature(raw: &str) -> CliResult<Option<i64>> {
    if raw == "none" {
        return Ok(None);
    }
    let number = raw.strip_prefix('F').unwrap_or(raw);
    number
        .parse::<i64>()
        .map(Some)
        .map_err(|_| CliError::Usage(format!("--feature expects F<n>, got \"{raw}\"")))
}

/// Edits one issue's mutable fields. The service enforces that edits are human
/// only and that at least one field is supplied.
pub fn run(rest: &[String], json: bool, deps: &CliDeps<'_>) -> CliResult<()> {
    let (positionals, flags) = parse_issue_edit_args(rest)?;
    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage("issue edit requires <KEY>".to_string()));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "issue edit accepts exactly one KEY argument".to_string(),
        ));
    }
    let priority = match flags.priority.as_deref() {
        Some(raw) => Some(issue_priority(raw)?),
        None => None,
    };
    let feature = match flags.feature.as_deref() {
        Some(raw) => Some(issue_feature(raw)?),
        None => None,
    };
    let parent = match flags.parent {
        Some(raw) if raw == "none" => Some(None),
        Some(raw) => Some(Some(raw)),
        None => None,
    };
    let input = UpdateIssueInput {
        key: key.clone(),
        title: flags.title,
        description: flags.description,
        priority,
        spec: None,
        feature,
        parent,
        actor: flags.actor,
        agent: flags.agent,
    };
    let issue = deps.backend.update_issue(input)?;
    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("updated issue {}\n", issue.key))?;
    }
    Ok(())
}
