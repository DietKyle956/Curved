//! `issue` commands: add, list, and show, plus dispatch for the write verbs in
//! the sibling `issue_*` modules. Ported from `runIssueCommand` and its
//! helpers in the retired TypeScript CLI.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::issues::{
    CreateIssueInput, IssueTimeline, ListIssuesOptions, create_issue, get_issue_timeline,
    list_issues,
};
use curved_domain::{Issue, IssueEvent, IssueRef};

use crate::commands::projects::{JsNumber, js_number, js_number_display};
use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

/// Subcommands that exist in the Node CLI and are dispatched here. The write
/// verbs live in their own modules under `commands/issue_*`.
const SUPPORTED: &str =
    "add, edit, list, label, comment, block, unblock, relate, unrelate, spec, unspec, show, move";

#[derive(Debug, Default)]
struct IssueAddFlags {
    description: Option<String>,
    priority: Option<String>,
    status: Option<String>,
    parent: Option<String>,
    feature: Option<String>,
    spec: bool,
    as_agent: bool,
}

#[derive(Debug, Default)]
struct IssueListFlags {
    status: Option<String>,
    feature: Option<String>,
    as_agent: bool,
}

#[derive(Debug, Default)]
struct IssueShowFlags {
    as_agent: bool,
}

/// Splits `issue add` arguments into positionals and known options. Options may
/// appear before or after positionals and the last occurrence wins. A value
/// option consumes the next token unconditionally, so a value may start with
/// `--`. There is deliberately no `--flag=value` form.
fn parse_issue_add_args(rest: &[String]) -> CliResult<(Vec<String>, IssueAddFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueAddFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--spec" => flags.spec = true,
            "--as-agent" => flags.as_agent = true,
            "--description" | "--priority" | "--status" | "--parent" | "--feature" => {
                let Some(value) = rest.get(index + 1) else {
                    return Err(CliError::Usage(format!("{arg} requires a value")));
                };
                index += 1;
                match arg {
                    "--description" => flags.description = Some(value.clone()),
                    "--priority" => flags.priority = Some(value.clone()),
                    "--status" => flags.status = Some(value.clone()),
                    "--feature" => flags.feature = Some(value.clone()),
                    _ => flags.parent = Some(value.clone()),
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

/// Collects positionals plus `--status <value>` and `--as-agent`.
fn parse_issue_list_args(rest: &[String]) -> CliResult<(Vec<String>, IssueListFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueListFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--as-agent" => flags.as_agent = true,
            "--status" | "--feature" => {
                let Some(value) = rest.get(index + 1) else {
                    return Err(CliError::Usage(format!("{arg} requires a value")));
                };
                index += 1;
                if arg == "--status" {
                    flags.status = Some(value.clone());
                } else {
                    flags.feature = Some(value.clone());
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

/// Collects positionals plus `--as-agent`.
fn parse_issue_show_args(rest: &[String]) -> CliResult<(Vec<String>, IssueShowFlags)> {
    let mut positionals = Vec::new();
    let mut flags = IssueShowFlags::default();

    for arg in rest {
        if arg == "--as-agent" {
            flags.as_agent = true;
        } else if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        } else {
            positionals.push(arg.clone());
        }
    }

    Ok((positionals, flags))
}

/// Parses an issue priority the way `Number(raw)` then `Number.isInteger` did,
/// printing invalid values with JavaScript's number formatting.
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
            if value.fract() == 0.0 {
                let integer = value as i64;
                if (1..=4).contains(&integer) {
                    return Ok(integer);
                }
            }
            Err(invalid(js_number_display(value)))
        }
    }
}

/// Parses a `--feature` reference: `F<n>` or a bare `<n>`. The syntax is the
/// CLI's concern; the service validates the positive range.
fn issue_feature(raw: &str) -> CliResult<i64> {
    let number = raw.strip_prefix('F').unwrap_or(raw);
    number
        .parse::<i64>()
        .map_err(|_| CliError::Usage(format!("--feature expects F<n>, got \"{raw}\"")))
}

fn join_or_dash(items: &[String]) -> String {
    if items.is_empty() {
        "-".to_string()
    } else {
        items.join(", ")
    }
}

fn format_issue_row(issue: &Issue) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\n",
        issue.key,
        issue.status,
        issue.priority,
        issue.title,
        issue.blocked_reason.as_deref().unwrap_or("-"),
        if issue.is_spec { "spec" } else { "-" },
    )
}

fn format_issue_show(timeline: &IssueTimeline) -> String {
    let issue = &timeline.issue;
    let mut lines = vec![
        format!("key: {}", issue.key),
        format!("status: {}", issue.status),
        format!("spec: {}", if issue.is_spec { "yes" } else { "no" }),
        format!("priority: {}", issue.priority),
        format!("title: {}", issue.title),
        format!("description: {}", issue.description),
        format!("parent: {}", issue.parent_key.as_deref().unwrap_or("-")),
    ];
    if let Some(feature) = &issue.feature {
        lines.push(format!("feature: F{} {}", feature.number, feature.title));
    }
    lines.push(format!("children: {}", timeline.children.len()));
    for child in &timeline.children {
        lines.push(format!(
            "  {}\t{}\t{}",
            child.key, child.status, child.title
        ));
    }
    lines.push(format!("labels: {}", join_or_dash(&issue.labels)));
    lines.push(format!("blocks: {}", join_or_dash(&issue.relations.blocks)));
    lines.push(format!(
        "blocked_by: {}",
        join_or_dash(&issue.relations.blocked_by)
    ));
    lines.push(format!(
        "blocked_reason: {}",
        issue.blocked_reason.as_deref().unwrap_or("-")
    ));
    lines.push(format!(
        "claimed_by: {}",
        issue.claimed_by.as_deref().unwrap_or("-")
    ));
    lines.push(format!("created_at: {}", issue.created_at));
    lines.push(format!("updated_at: {}", issue.updated_at));
    lines.push(String::new());
    lines.push("timeline:".to_string());
    for event in &timeline.events {
        lines.push(format!(
            "{}\t{}\t{}\t{}\t{}",
            event.id,
            event.kind,
            event.actor_type,
            event.created_at,
            event.body.as_deref().unwrap_or("-"),
        ));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The show payload: the issue fields first (in domain order), then `events`
/// and `children`, so JSON key order matches the Node oracle.
#[derive(serde::Serialize)]
struct IssueShowJson {
    #[serde(flatten)]
    issue: Issue,
    events: Vec<IssueEvent>,
    children: Vec<IssueRef>,
}

/// Dispatches one issue subcommand. The subcommand and remaining words were
/// already split by the top-level parser.
pub fn run(
    subcommand: Option<&str>,
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    match subcommand {
        Some("add") => run_add(rest, json, deps, runtime),
        Some("edit") => crate::commands::issue_edit::run(rest, json, deps, runtime),
        Some("list") => run_list(rest, json, deps, runtime),
        Some("label") => crate::commands::issue_label::run(rest, json, deps, runtime),
        Some("comment") => crate::commands::issue_comment::run(rest, json, deps, runtime),
        Some("block") => crate::commands::issue_block::run_block(rest, json, deps, runtime),
        Some("unblock") => crate::commands::issue_block::run_unblock(rest, json, deps, runtime),
        Some("relate") => crate::commands::issue_relate::run_relate(rest, json, deps, runtime),
        Some("unrelate") => crate::commands::issue_relate::run_unrelate(rest, json, deps, runtime),
        Some("spec") => crate::commands::issue_spec::run_spec(rest, json, deps, runtime),
        Some("unspec") => crate::commands::issue_spec::run_unspec(rest, json, deps, runtime),
        Some("show") => run_show(rest, json, deps, runtime),
        Some("move") => crate::commands::issue_move::run(rest, json, deps, runtime),
        Some(other) => Err(CliError::Usage(format!(
            "unknown issue subcommand \"{other}\""
        ))),
        None => Err(CliError::Usage(format!(
            "issue requires a subcommand ({SUPPORTED})"
        ))),
    }
}

fn run_add(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (positionals, flags) = parse_issue_add_args(rest)?;
    let Some((project, words)) = positionals.split_first() else {
        return Err(CliError::Usage(
            "issue add requires <PROJECT> <title...>".to_string(),
        ));
    };
    if words.is_empty() {
        return Err(CliError::Usage(
            "issue add requires <PROJECT> <title...>".to_string(),
        ));
    }
    let title = words.join(" ");
    // Node authenticate first inside `withAgent`, then validates in
    // `createIssue`, so a missing token wins over a bad priority.
    if flags.as_agent {
        let token = deps.require_agent_token()?;
        let store = deps.ports.reader();
        runtime.block_on(authenticate_agent(store.as_ref(), token))?;
    }
    let priority = match flags.priority.as_deref() {
        Some(raw) => Some(issue_priority(raw)?),
        None => None,
    };
    let feature = match flags.feature.as_deref() {
        Some(raw) => Some(issue_feature(raw)?),
        None => None,
    };
    let actor = if flags.as_agent {
        Some("agent".to_string())
    } else {
        None
    };
    let input = CreateIssueInput {
        project: project.clone(),
        title,
        description: flags.description,
        priority,
        status: flags.status,
        parent: flags.parent,
        spec: flags.spec,
        feature,
        actor,
    };
    let issue = runtime.block_on(create_issue(deps.ports, input))?;
    if json {
        output::print_json(&issue)?;
    } else {
        output::write_stdout(&format!("created issue {} ({})\n", issue.key, issue.title))?;
    }
    Ok(())
}

fn run_list(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (positionals, flags) = parse_issue_list_args(rest)?;
    let mut positionals = positionals.into_iter();
    let project = positionals.next();
    if positionals.next().is_some() {
        return Err(CliError::Usage(
            "issue list accepts at most one PROJECT argument".to_string(),
        ));
    }
    let feature = flags
        .feature
        .as_deref()
        .map(|raw| raw.strip_prefix('F').unwrap_or(raw).to_string());
    if feature.is_some() && project.is_none() {
        return Err(CliError::Usage("--feature requires a project".to_string()));
    }
    let agent_name = if flags.as_agent {
        let token = deps.require_agent_token()?;
        let store = deps.ports.reader();
        Some(
            runtime
                .block_on(authenticate_agent(store.as_ref(), token))?
                .name,
        )
    } else {
        None
    };
    let actor = if flags.as_agent { Some("agent") } else { None };
    let store = deps.ports.reader();
    let issues = runtime.block_on(list_issues(
        store.as_ref(),
        Some(ListIssuesOptions {
            project,
            status: flags.status,
            feature,
        }),
        actor,
        agent_name.as_deref(),
    ))?;
    if json {
        output::print_json(&issues)?;
    } else {
        let mut text = String::new();
        for issue in &issues {
            text.push_str(&format_issue_row(issue));
        }
        output::write_stdout(&text)?;
    }
    Ok(())
}

fn run_show(
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    let (positionals, flags) = parse_issue_show_args(rest)?;
    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage("issue show requires <KEY>".to_string()));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "issue show accepts exactly one KEY argument".to_string(),
        ));
    }
    let agent_name = if flags.as_agent {
        let token = deps.require_agent_token()?;
        let store = deps.ports.reader();
        Some(
            runtime
                .block_on(authenticate_agent(store.as_ref(), token))?
                .name,
        )
    } else {
        None
    };
    let actor = if flags.as_agent { Some("agent") } else { None };
    let store = deps.ports.reader();
    let timeline = runtime.block_on(get_issue_timeline(
        store.as_ref(),
        key,
        actor,
        agent_name.as_deref(),
    ))?;
    if json {
        output::print_json(&IssueShowJson {
            issue: timeline.issue,
            events: timeline.events,
            children: timeline.children,
        })?;
    } else {
        output::write_stdout(&format_issue_show(&timeline))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use curved_domain::{
        ActorType, EventKind, FeatureStatus, IssueFeature, IssueRelations, Priority, Status,
    };

    fn issue(status: Status, is_spec: bool, priority: u8) -> Issue {
        Issue {
            id: 1,
            key: "TAC-1".to_string(),
            project_id: 1,
            project_key: "TAC".to_string(),
            number: 1,
            title: "First task".to_string(),
            description: "Body".to_string(),
            status,
            is_spec,
            allowed_transitions: vec![Status::Todo],
            priority: Priority::try_from(priority).expect("valid priority"),
            parent_id: Some(0),
            parent_key: Some("TAC-0".to_string()),
            blocked_reason: Some("Waiting on the API".to_string()),
            claimed_by: Some("alice".to_string()),
            labels: vec!["bug".to_string(), "urgent".to_string()],
            relations: IssueRelations {
                blocks: vec!["TAC-2".to_string(), "TAC-3".to_string()],
                blocked_by: vec!["TAC-4".to_string()],
            },
            feature: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-02T00:00:00Z".to_string(),
        }
    }

    fn event(
        id: i64,
        kind: EventKind,
        actor_type: ActorType,
        body: Option<&str>,
        created_at: &str,
    ) -> IssueEvent {
        IssueEvent {
            id,
            issue_id: 1,
            kind,
            actor_type,
            from_status: None,
            to_status: Some(Status::Backlog),
            body: body.map(str::to_string),
            created_at: created_at.to_string(),
        }
    }

    #[test]
    fn show_renders_every_field_and_timeline_entry() {
        let timeline = IssueTimeline {
            issue: issue(Status::InProgress, true, 2),
            events: vec![
                event(
                    10,
                    EventKind::Created,
                    ActorType::Human,
                    None,
                    "2026-01-01T00:00:00Z",
                ),
                event(
                    11,
                    EventKind::Comment,
                    ActorType::Agent,
                    Some("Looks good"),
                    "2026-01-03T00:00:00Z",
                ),
            ],
            children: vec![
                IssueRef {
                    key: "TAC-2".to_string(),
                    title: "Second task".to_string(),
                    status: Status::Todo,
                },
                IssueRef {
                    key: "TAC-3".to_string(),
                    title: "Third task".to_string(),
                    status: Status::Done,
                },
            ],
        };

        let expected = [
            "key: TAC-1",
            "status: in_progress",
            "spec: yes",
            "priority: 2",
            "title: First task",
            "description: Body",
            "parent: TAC-0",
            "children: 2",
            "  TAC-2\ttodo\tSecond task",
            "  TAC-3\tdone\tThird task",
            "labels: bug, urgent",
            "blocks: TAC-2, TAC-3",
            "blocked_by: TAC-4",
            "blocked_reason: Waiting on the API",
            "claimed_by: alice",
            "created_at: 2026-01-01T00:00:00Z",
            "updated_at: 2026-01-02T00:00:00Z",
            "",
            "timeline:",
            "10\tcreated\thuman\t2026-01-01T00:00:00Z\t-",
            "11\tcomment\tagent\t2026-01-03T00:00:00Z\tLooks good",
            "",
        ]
        .join("\n");

        assert_eq!(format_issue_show(&timeline), expected);
    }

    #[test]
    fn show_renders_the_related_feature() {
        let mut with_feature = issue(Status::Backlog, false, 3);
        with_feature.feature = Some(IssueFeature {
            number: 7,
            title: "Payments".to_string(),
            status: FeatureStatus::Planned,
        });
        let timeline = IssueTimeline {
            issue: with_feature,
            events: Vec::new(),
            children: Vec::new(),
        };
        let rendered = format_issue_show(&timeline);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines[7], "feature: F7 Payments");
    }

    #[test]
    fn feature_reference_accepts_both_forms() {
        assert_eq!(issue_feature("F3").expect("accepts F3"), 3);
        assert_eq!(issue_feature("12").expect("accepts 12"), 12);
        assert_eq!(
            issue_feature("nope"),
            Err(CliError::Usage(
                "--feature expects F<n>, got \"nope\"".to_string()
            ))
        );
    }

    #[test]
    fn list_row_marks_specs_and_placeholders() {
        assert_eq!(
            format_issue_row(&issue(Status::Backlog, true, 3)),
            "TAC-1\tbacklog\t3\tFirst task\tWaiting on the API\tspec\n"
        );

        let mut plain = issue(Status::Backlog, false, 3);
        plain.blocked_reason = None;
        assert_eq!(
            format_issue_row(&plain),
            "TAC-1\tbacklog\t3\tFirst task\t-\t-\n"
        );
    }

    #[test]
    fn priority_accepts_js_integers_in_range() {
        assert_eq!(issue_priority("2").expect("accepts 2"), 2);
        assert_eq!(issue_priority(" 4 ").expect("trims like Number"), 4);
        assert_eq!(issue_priority("0x2").expect("accepts hex"), 2);
    }

    #[test]
    fn priority_rejects_non_integers_with_the_js_display() {
        assert_eq!(
            issue_priority("1.5"),
            Err(CliError::Service {
                code: "validation".to_string(),
                message: "issue priority must be an integer between 1 and 4, got \"1.5\""
                    .to_string(),
            })
        );
        assert_eq!(
            issue_priority("nan"),
            Err(CliError::Service {
                code: "validation".to_string(),
                message: "issue priority must be an integer between 1 and 4, got \"NaN\""
                    .to_string(),
            })
        );
        assert_eq!(
            issue_priority("5"),
            Err(CliError::Service {
                code: "validation".to_string(),
                message: "issue priority must be an integer between 1 and 4, got \"5\"".to_string(),
            })
        );
    }
}
