//! `project` commands. Ported from `runProjectCommand` and its helpers in
//! the retired TypeScript CLI.

use curved_application::use_cases::projects::{
    CreateProjectInput, DeleteProjectInput, ListProjectsOptions, UpdateProjectInput,
};
use curved_domain::{ProjectWithProgress, js_trim};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

const SUPPORTED: &str = "add, list, show, edit, archive, restore, delete";

#[derive(Debug, Default)]
struct ProjectFlags {
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    status: Option<String>,
    priority: Option<String>,
    start: Option<String>,
    target: Option<String>,
    all: bool,
    yes: bool,
    as_agent: bool,
}

const AS_AGENT_ONLY_READS: &str = "--as-agent is only accepted by project list and show";

/// Splits project arguments into positionals and known options. Options may
/// appear before or after positionals and the last occurrence wins. A value
/// option consumes the next token unconditionally, so a value may start with
/// `--`. There is deliberately no `--flag=value` form.
fn parse_project_args(rest: &[String]) -> CliResult<(Vec<String>, ProjectFlags)> {
    let mut positionals = Vec::new();
    let mut flags = ProjectFlags::default();
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--all" => {
                flags.all = true;
            }
            "--yes" => {
                flags.yes = true;
            }
            "--as-agent" => {
                flags.as_agent = true;
            }
            "--name" | "--summary" | "--description" | "--status" | "--priority" | "--start"
            | "--target" => {
                let Some(value) = rest.get(index + 1) else {
                    return Err(CliError::Usage(format!("{arg} requires a value")));
                };
                index += 1;
                match arg {
                    "--name" => flags.name = Some(value.clone()),
                    "--summary" => flags.summary = Some(value.clone()),
                    "--description" => flags.description = Some(value.clone()),
                    "--status" => flags.status = Some(value.clone()),
                    "--priority" => flags.priority = Some(value.clone()),
                    "--start" => flags.start = Some(value.clone()),
                    _ => flags.target = Some(value.clone()),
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

fn has_project_data_flags(flags: &ProjectFlags) -> bool {
    flags.name.is_some()
        || flags.summary.is_some()
        || flags.description.is_some()
        || flags.status.is_some()
        || flags.priority.is_some()
        || flags.start.is_some()
        || flags.target.is_some()
        || flags.all
}

fn format_project_row(project: &ProjectWithProgress) -> String {
    let priority = match project.priority {
        Some(priority) => priority.to_string(),
        None => "-".to_string(),
    };
    let target = project.target_date.as_deref().unwrap_or("-");
    let archived = if project.archived_at.is_none() {
        "no"
    } else {
        "yes"
    };
    format!(
        "{}\t{}\t{}\t{}\t{}/{}\t{}\t{}\n",
        project.key,
        project.name,
        project.status,
        priority,
        project.progress.done,
        project.progress.total,
        target,
        archived,
    )
}

fn format_project_show(project: &ProjectWithProgress) -> String {
    let priority = match project.priority {
        Some(priority) => priority.to_string(),
        None => "-".to_string(),
    };
    let start = project.start_date.as_deref().unwrap_or("-");
    let target = project.target_date.as_deref().unwrap_or("-");
    let archived = if project.archived_at.is_none() {
        "no"
    } else {
        "yes"
    };
    [
        format!("{}\t{}", project.key, project.name),
        format!("status\t{}", project.status),
        format!("priority\t{priority}"),
        format!("start\t{start}"),
        format!("target\t{target}"),
        format!(
            "progress\t{}/{}",
            project.progress.done, project.progress.total
        ),
        format!("archived\t{archived}"),
        format!("summary\t{}", project.summary),
        format!("description\t{}", project.description),
        String::new(),
    ]
    .join("\n")
}

/// A value parsed the way JavaScript's `Number(raw)` would parse it, keeping
/// the special values distinct so error messages can print them verbatim.
#[derive(Debug, Clone, Copy)]
pub(crate) enum JsNumber {
    NaN,
    Infinity,
    NegInfinity,
    Finite(f64),
}

pub(crate) fn js_number(raw: &str) -> JsNumber {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() {
        return JsNumber::Finite(0.0);
    }
    match trimmed {
        "Infinity" | "+Infinity" => return JsNumber::Infinity,
        "-Infinity" => return JsNumber::NegInfinity,
        _ => {}
    }
    if let Some(digits) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return parse_js_hex(digits);
    }
    if !is_js_decimal(trimmed) {
        return JsNumber::NaN;
    }
    match trimmed.parse::<f64>() {
        Ok(value) => normalize_f64(value),
        Err(_) => JsNumber::NaN,
    }
}

fn normalize_f64(value: f64) -> JsNumber {
    if value.is_nan() {
        JsNumber::NaN
    } else if value.is_infinite() {
        if value.is_sign_positive() {
            JsNumber::Infinity
        } else {
            JsNumber::NegInfinity
        }
    } else {
        JsNumber::Finite(value)
    }
}

fn parse_js_hex(digits: &str) -> JsNumber {
    if digits.is_empty() {
        return JsNumber::NaN;
    }
    let mut value = 0.0_f64;
    for character in digits.chars() {
        match character.to_digit(16) {
            Some(digit) => value = value * 16.0 + f64::from(digit),
            None => return JsNumber::NaN,
        }
    }
    normalize_f64(value)
}

/// The decimal grammar `Number` accepts: an optional sign, a mantissa of
/// digits with at most one dot, and an optional exponent.
fn is_js_decimal(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    if matches!(chars.peek(), Some('+') | Some('-')) {
        chars.next();
    }
    let mut mantissa_digits = 0;
    let mut seen_dot = false;
    loop {
        match chars.peek() {
            Some(character) if character.is_ascii_digit() => {
                mantissa_digits += 1;
                chars.next();
            }
            Some('.') if !seen_dot => {
                seen_dot = true;
                chars.next();
            }
            _ => break,
        }
    }
    if mantissa_digits == 0 {
        return false;
    }
    if matches!(chars.peek(), Some('e') | Some('E')) {
        chars.next();
        if matches!(chars.peek(), Some('+') | Some('-')) {
            chars.next();
        }
        let mut exponent_digits = 0;
        while let Some(character) = chars.peek() {
            if !character.is_ascii_digit() {
                return false;
            }
            exponent_digits += 1;
            chars.next();
        }
        if exponent_digits == 0 {
            return false;
        }
    }
    chars.next().is_none()
}

/// Magnitude bound of `i64` as an `f64` (`2^63`), used to decide whether a
/// finite float converts back to an exact integer.
pub(crate) const I64_UPPER: f64 = 9_223_372_036_854_775_808.0;

pub(crate) fn js_number_display(value: f64) -> String {
    // `String(number)` switches to exponential notation at 1e21 and below
    // 1e-6, with an explicit `+` on a positive exponent.
    let magnitude = value.abs();
    if value != 0.0 && (magnitude >= 1e21 || magnitude < 1e-6) {
        let text = format!("{value:e}");
        return match text.find('e') {
            Some(index) if !text[index + 1..].starts_with('-') => {
                format!("{}+{}", &text[..=index], &text[index + 1..])
            }
            _ => text,
        };
    }
    if value.fract() == 0.0 && (-I64_UPPER..I64_UPPER).contains(&value) {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// Parses a project priority the way `Number(raw)` then `Number.isInteger`
/// did, routing the domain range check through the shared validator.
fn project_priority(raw: &str) -> CliResult<i64> {
    let number = js_number(raw);
    let display = match number {
        JsNumber::NaN => "NaN".to_string(),
        JsNumber::Infinity => "Infinity".to_string(),
        JsNumber::NegInfinity => "-Infinity".to_string(),
        JsNumber::Finite(value) => js_number_display(value),
    };
    let invalid = || CliError::Service {
        code: "validation".to_string(),
        message: format!(
            "project priority must be null or an integer between 1 and 4, got \"{display}\""
        ),
    };
    match number {
        JsNumber::Finite(value) => {
            if value.fract() != 0.0 || !(-I64_UPPER..I64_UPPER).contains(&value) {
                Err(invalid())
            } else {
                Ok(value as i64)
            }
        }
        JsNumber::NaN | JsNumber::Infinity | JsNumber::NegInfinity => Err(invalid()),
    }
}

pub fn run(
    subcommand: Option<&str>,
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
) -> CliResult<()> {
    match subcommand {
        Some("add") => run_add(rest, json, deps),
        Some("list") => run_list(rest, json, deps),
        Some("show") => run_show_like("show", rest, json, deps),
        Some("archive") => run_show_like("archive", rest, json, deps),
        Some("restore") => run_show_like("restore", rest, json, deps),
        Some("edit") => run_edit(rest, json, deps),
        Some("delete") => run_delete(rest, json, deps),
        None => Err(CliError::Usage(format!(
            "project requires a subcommand ({SUPPORTED})"
        ))),
        Some(other) => Err(CliError::Usage(format!(
            "unknown project subcommand \"{other}\" (supported: {SUPPORTED})"
        ))),
    }
}

fn run_add(rest: &[String], json: bool, deps: &CliDeps<'_>) -> CliResult<()> {
    let (positionals, flags) = parse_project_args(rest)?;
    if flags.as_agent {
        return Err(CliError::Usage(AS_AGENT_ONLY_READS.to_string()));
    }
    if flags.all {
        return Err(CliError::Usage(
            "--all is only accepted by project list".to_string(),
        ));
    }
    if flags.name.is_some() {
        return Err(CliError::Usage(
            "project add takes the name as positional arguments, not --name".to_string(),
        ));
    }
    if flags.yes {
        return Err(CliError::Usage(
            "--yes is only accepted by project delete".to_string(),
        ));
    }
    let Some((key, words)) = positionals.split_first() else {
        return Err(CliError::Usage(
            "project add requires <KEY> <name...>".to_string(),
        ));
    };
    if words.is_empty() {
        return Err(CliError::Usage(
            "project add requires <KEY> <name...>".to_string(),
        ));
    }
    let name = words.join(" ");
    let priority = match flags.priority.as_deref() {
        Some(raw) => Some(project_priority(raw)?),
        None => None,
    };
    let input = CreateProjectInput {
        key: key.clone(),
        name,
        summary: flags.summary,
        description: flags.description,
        status: flags.status,
        priority,
        start_date: flags.start,
        target_date: flags.target,
    };
    let project = deps.backend.create_project(input)?;
    if json {
        output::print_json(&project)?;
    } else {
        output::write_stdout(&format!(
            "created project {} ({})\n",
            project.key, project.name
        ))?;
    }
    Ok(())
}

fn run_list(rest: &[String], json: bool, deps: &CliDeps<'_>) -> CliResult<()> {
    let (positionals, flags) = parse_project_args(rest)?;
    if !positionals.is_empty() {
        return Err(CliError::Usage(
            "project list accepts no positional arguments".to_string(),
        ));
    }
    if flags.yes {
        return Err(CliError::Usage(
            "--yes is only accepted by project delete".to_string(),
        ));
    }
    let agent_name = if flags.as_agent {
        deps.require_agent_token()?;
        Some(deps.backend.authenticate_agent()?)
    } else {
        None
    };
    let actor = if flags.as_agent { Some("agent") } else { None };
    let projects = deps.backend.list_projects(
        Some(ListProjectsOptions {
            include_archived: flags.all,
        }),
        actor,
        agent_name.as_deref(),
    )?;
    if json {
        output::print_json(&projects)?;
    } else {
        let mut text = String::new();
        for project in &projects {
            text.push_str(&format_project_row(project));
        }
        output::write_stdout(&text)?;
    }
    Ok(())
}

fn run_show_like(
    subcommand: &str,
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
) -> CliResult<()> {
    let (positionals, flags) = parse_project_args(rest)?;
    if subcommand != "show" && flags.as_agent {
        return Err(CliError::Usage(AS_AGENT_ONLY_READS.to_string()));
    }
    if has_project_data_flags(&flags) || flags.yes {
        return Err(CliError::Usage(format!(
            "project {subcommand} accepts no options"
        )));
    }
    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage(format!(
            "project {subcommand} requires <KEY>"
        )));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(format!(
            "project {subcommand} accepts exactly one KEY argument"
        )));
    }
    let project = if subcommand == "show" {
        let agent_name = if flags.as_agent {
            deps.require_agent_token()?;
            Some(deps.backend.authenticate_agent()?)
        } else {
            None
        };
        let actor = if flags.as_agent { Some("agent") } else { None };
        deps.backend
            .get_project(key, actor, agent_name.as_deref())?
    } else {
        let input = UpdateProjectInput {
            key: key.clone(),
            archived: Some(subcommand == "archive"),
            ..UpdateProjectInput::default()
        };
        deps.backend.update_project(input)?
    };
    if json {
        output::print_json(&project)?;
    } else if subcommand == "show" {
        output::write_stdout(&format_project_show(&project))?;
    } else {
        let verb = if subcommand == "archive" {
            "archived"
        } else {
            "restored"
        };
        output::write_stdout(&format!("{verb} project {}\n", project.key))?;
    }
    Ok(())
}

fn run_edit(rest: &[String], json: bool, deps: &CliDeps<'_>) -> CliResult<()> {
    let (positionals, flags) = parse_project_args(rest)?;
    if flags.as_agent {
        return Err(CliError::Usage(AS_AGENT_ONLY_READS.to_string()));
    }
    if flags.all {
        return Err(CliError::Usage(
            "--all is only accepted by project list".to_string(),
        ));
    }
    if flags.yes {
        return Err(CliError::Usage(
            "--yes is only accepted by project delete".to_string(),
        ));
    }
    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage("project edit requires <KEY>".to_string()));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "project edit accepts exactly one KEY argument".to_string(),
        ));
    }
    let priority = match flags.priority.as_deref() {
        None => None,
        Some("none") => Some(None),
        Some(raw) => Some(Some(project_priority(raw)?)),
    };
    let start_date = match flags.start.as_deref() {
        None => None,
        Some("none") => Some(None),
        Some(value) => Some(Some(value.to_string())),
    };
    let target_date = match flags.target.as_deref() {
        None => None,
        Some("none") => Some(None),
        Some(value) => Some(Some(value.to_string())),
    };
    let input = UpdateProjectInput {
        key: key.clone(),
        name: flags.name,
        summary: flags.summary,
        description: flags.description,
        status: flags.status,
        priority,
        start_date,
        target_date,
        archived: None,
        actor: None,
        agent: None,
    };
    let project = deps.backend.update_project(input)?;
    if json {
        output::print_json(&project)?;
    } else {
        output::write_stdout(&format!("updated project {}\n", project.key))?;
    }
    Ok(())
}

fn run_delete(rest: &[String], json: bool, deps: &CliDeps<'_>) -> CliResult<()> {
    let (positionals, flags) = parse_project_args(rest)?;
    if flags.as_agent {
        return Err(CliError::Usage(AS_AGENT_ONLY_READS.to_string()));
    }
    if has_project_data_flags(&flags) {
        return Err(CliError::Usage(
            "project delete accepts only <KEY> and --yes".to_string(),
        ));
    }
    if !flags.yes {
        return Err(CliError::Usage(
            "project delete requires --yes: it removes the project and everything it owns"
                .to_string(),
        ));
    }
    let Some((key, extra)) = positionals.split_first() else {
        return Err(CliError::Usage("project delete requires <KEY>".to_string()));
    };
    if !extra.is_empty() {
        return Err(CliError::Usage(
            "project delete accepts exactly one KEY argument".to_string(),
        ));
    }
    let input = DeleteProjectInput {
        key: key.clone(),
        confirm_key: key.clone(),
        actor: None,
        agent: None,
    };
    let deleted = deps.backend.delete_project(input)?;
    if json {
        output::print_json(&serde_json::json!({ "key": deleted.key }))?;
    } else {
        output::write_stdout(&format!("deleted project {}\n", deleted.key))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use curved_domain::{ByStatus, Priority, ProjectProgress, ProjectStatus};

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn project(
        priority: Option<Priority>,
        start_date: Option<&str>,
        target_date: Option<&str>,
        archived_at: Option<&str>,
    ) -> ProjectWithProgress {
        ProjectWithProgress {
            id: 7,
            key: "CRV".to_string(),
            name: "Curved".to_string(),
            summary: "Summary text".to_string(),
            description: "Description text".to_string(),
            status: ProjectStatus::Planned,
            priority,
            start_date: start_date.map(str::to_string),
            target_date: target_date.map(str::to_string),
            archived_at: archived_at.map(str::to_string),
            next_number: 3,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-02T00:00:00Z".to_string(),
            progress: ProjectProgress {
                total: 2,
                done: 1,
                by_status: ByStatus {
                    backlog: 1,
                    todo: 0,
                    in_progress: 1,
                    in_review: 0,
                    done: 0,
                },
            },
        }
    }

    #[test]
    fn flags_may_precede_or_follow_positionals() {
        let (positionals, flags) =
            parse_project_args(&strings(&["--all", "CRV", "extra", "--yes"])).expect("parses");

        assert_eq!(positionals, strings(&["CRV", "extra"]));
        assert!(flags.all);
        assert!(flags.yes);
    }

    #[test]
    fn last_flag_occurrence_wins() {
        let (positionals, flags) =
            parse_project_args(&strings(&["CRV", "--name", "first", "--name", "second"]))
                .expect("parses");

        assert_eq!(positionals, strings(&["CRV"]));
        assert_eq!(flags.name.as_deref(), Some("second"));
    }

    #[test]
    fn value_flag_consumes_a_dash_prefixed_token() {
        // The parser intentionally reads the next token unconditionally, so a
        // value may look like a flag instead of being rejected.
        let (_, flags) = parse_project_args(&strings(&["--name", "--all"])).expect("parses");
        assert_eq!(flags.name.as_deref(), Some("--all"));
        assert!(!flags.all);

        let (_, flags) =
            parse_project_args(&strings(&["--summary", "--description"])).expect("parses");
        assert_eq!(flags.summary.as_deref(), Some("--description"));
        assert_eq!(flags.description, None);
    }

    #[test]
    fn value_flags_require_a_following_token() {
        for flag in [
            "--name",
            "--summary",
            "--description",
            "--status",
            "--priority",
            "--start",
            "--target",
        ] {
            match parse_project_args(&strings(&[flag])) {
                Ok(_) => panic!("{flag} without a value should fail"),
                Err(error) => assert_eq!(
                    error,
                    CliError::Usage(format!("{flag} requires a value")),
                    "{flag} missing value error"
                ),
            }
        }
    }

    #[test]
    fn inline_flag_values_are_unknown_options() {
        match parse_project_args(&strings(&["--name=value"])) {
            Ok(_) => panic!("--flag=value form should be rejected"),
            Err(error) => assert_eq!(
                error,
                CliError::Usage("unknown option \"--name=value\"".to_string())
            ),
        }
    }

    #[test]
    fn row_renders_every_field_for_a_populated_project() {
        let project = project(
            Some(Priority::try_from(2u8).expect("valid priority")),
            Some("2026-01-01"),
            Some("2026-02-14"),
            Some("2026-03-01T00:00:00Z"),
        );

        assert_eq!(
            format_project_row(&project),
            "CRV\tCurved\tplanned\t2\t1/2\t2026-02-14\tyes\n"
        );
    }

    #[test]
    fn row_renders_placeholders_for_absent_fields() {
        let project = project(None, None, None, None);

        assert_eq!(
            format_project_row(&project),
            "CRV\tCurved\tplanned\t-\t1/2\t-\tno\n"
        );
    }

    #[test]
    fn show_renders_every_field_for_a_populated_project() {
        let project = project(
            Some(Priority::try_from(4u8).expect("valid priority")),
            Some("2026-01-01"),
            Some("2026-02-14"),
            Some("2026-03-01T00:00:00Z"),
        );

        let expected = [
            "CRV\tCurved",
            "status\tplanned",
            "priority\t4",
            "start\t2026-01-01",
            "target\t2026-02-14",
            "progress\t1/2",
            "archived\tyes",
            "summary\tSummary text",
            "description\tDescription text",
            "",
        ]
        .join("\n");
        assert_eq!(format_project_show(&project), expected);
    }

    #[test]
    fn show_renders_placeholders_for_absent_fields() {
        let project = project(None, None, None, None);

        let expected = [
            "CRV\tCurved",
            "status\tplanned",
            "priority\t-",
            "start\t-",
            "target\t-",
            "progress\t1/2",
            "archived\tno",
            "summary\tSummary text",
            "description\tDescription text",
            "",
        ]
        .join("\n");
        assert_eq!(format_project_show(&project), expected);
    }
}
