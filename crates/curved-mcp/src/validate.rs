//! Explicit per-tool validation over the raw `arguments` object.
//!
//! This reproduces zod 4.6.7's observable behaviour instead of deriving a
//! validator: fields are checked in schema declaration order, every failing
//! field is reported, unknown keys are stripped, `minLength`/`maxLength` count
//! Unicode code points, and the messages are the pinned zod wording. The
//! `null` case is a type error because an explicit `null` is not an absent
//! optional field.

use serde_json::{Map, Value};

/// The raw `arguments` object of a `tools/call`. Absent arguments arrive as an
/// empty object; unknown keys are ignored.
pub type Args = Map<String, Value>;

pub struct AddRelationArgs {
    pub blocked: String,
    pub blocking: String,
}

pub struct ClaimNextArgs {
    pub project: Option<String>,
}

pub struct CommentArgs {
    pub key: String,
    pub body: String,
}

pub struct CreateFeatureArgs {
    pub project: String,
    pub title: String,
    pub description: Option<String>,
}

pub struct CreateIssueArgs {
    pub project: String,
    pub title: String,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub parent: Option<String>,
    pub feature: Option<i64>,
}

pub struct GetIssueArgs {
    pub key: String,
}

pub struct ListFeaturesArgs {
    pub project: String,
    pub status: Option<String>,
}

pub struct ListReadyArgs {
    pub project: Option<String>,
}

pub struct MarkBlockedArgs {
    pub key: String,
    pub reason: String,
}

pub struct ReleaseClaimArgs {
    pub key: String,
}

pub struct RemoveRelationArgs {
    pub blocked: String,
    pub blocking: String,
}

pub struct SubmitForReviewArgs {
    pub key: String,
    pub summary: String,
}

const PROJECT_KEY_MESSAGE: &str = "project key must match ^[A-Z][A-Z0-9]{1,9}$";
const ISSUE_KEY_MESSAGE: &str = "issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$";
const FEATURE_STATUS_MESSAGE: &str =
    r#"Invalid option: expected one of "planned"|"in_progress"|"done""#;

fn received_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn expected_string(value: &Value) -> String {
    format!(
        "Invalid input: expected string, received {}",
        received_type(value)
    )
}

fn expected_number(value: &Value) -> String {
    format!(
        "Invalid input: expected number, received {}",
        received_type(value)
    )
}

/// A missing required field, which zod reports as the `undefined` type.
fn missing_string() -> String {
    "Invalid input: expected string, received undefined".to_owned()
}

fn required_string(args: &Args, field: &str) -> Result<String, String> {
    match args.get(field) {
        None => Err(missing_string()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(value) => Err(expected_string(value)),
    }
}

fn optional_string(args: &Args, field: &str) -> Result<Option<String>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(value) => Err(expected_string(value)),
    }
}

fn project_key_core(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_uppercase() {
        return false;
    }
    let rest: Vec<char> = chars.collect();
    (1..=9).contains(&rest.len())
        && rest
            .iter()
            .all(|character| character.is_ascii_uppercase() || character.is_ascii_digit())
}

// JS `$` without the `m` flag matches only at end of input, so the raw string
// is tested exactly as the zod pattern does: no trailing-newline trimming.
fn is_project_key(value: &str) -> bool {
    project_key_core(value)
}

fn is_issue_key(value: &str) -> bool {
    let Some((project, number)) = value.split_once('-') else {
        return false;
    };
    project_key_core(project)
        && (1..=6).contains(&number.len())
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn project_key(args: &Args, field: &str) -> Result<String, String> {
    let value = required_string(args, field)?;
    if is_project_key(&value) {
        Ok(value)
    } else {
        Err(PROJECT_KEY_MESSAGE.to_owned())
    }
}

fn optional_project_key(args: &Args, field: &str) -> Result<Option<String>, String> {
    let Some(value) = optional_string(args, field)? else {
        return Ok(None);
    };
    if is_project_key(&value) {
        Ok(Some(value))
    } else {
        Err(PROJECT_KEY_MESSAGE.to_owned())
    }
}

fn issue_key(args: &Args, field: &str) -> Result<String, String> {
    let value = required_string(args, field)?;
    if is_issue_key(&value) {
        Ok(value)
    } else {
        Err(ISSUE_KEY_MESSAGE.to_owned())
    }
}

fn optional_issue_key(args: &Args, field: &str) -> Result<Option<String>, String> {
    let Some(value) = optional_string(args, field)? else {
        return Ok(None);
    };
    if is_issue_key(&value) {
        Ok(Some(value))
    } else {
        Err(ISSUE_KEY_MESSAGE.to_owned())
    }
}

/// A bounded string: type, then `minLength`, then `maxLength`, each counting
/// Unicode code points exactly as zod does.
fn bounded_string(
    args: &Args,
    field: &str,
    minimum: Option<usize>,
    maximum: Option<usize>,
) -> Result<String, String> {
    let value = required_string(args, field)?;
    let length = value.chars().count();
    if let Some(minimum) = minimum
        && length < minimum
    {
        return Err(format!(
            "Too small: expected string to have >={minimum} characters"
        ));
    }
    if let Some(maximum) = maximum
        && length > maximum
    {
        return Err(format!(
            "Too big: expected string to have <={maximum} characters"
        ));
    }
    Ok(value)
}

/// `z.number().int().min(1).max(4)`: type, then integrality, then bounds. The
/// JavaScript `Number.isInteger` rule is applied, so `1.0` is an integer.
fn priority(args: &Args, field: &str) -> Result<Option<i64>, String> {
    let Some(value) = args.get(field) else {
        return Ok(None);
    };
    let Value::Number(number) = value else {
        return Err(expected_number(value));
    };
    let number = number
        .as_f64()
        .ok_or_else(|| "Invalid input: expected int, received number".to_owned())?;
    if number.fract() != 0.0 {
        return Err("Invalid input: expected int, received number".to_owned());
    }
    if number < 1.0 {
        return Err("Too small: expected number to be >=1".to_owned());
    }
    if number > 4.0 {
        return Err("Too big: expected number to be <=4".to_owned());
    }
    Ok(Some(number as i64))
}

/// `z.number().int().min(1)`: type, then integrality, then the lower bound.
fn feature_number(args: &Args, field: &str) -> Result<Option<i64>, String> {
    let Some(value) = args.get(field) else {
        return Ok(None);
    };
    let Value::Number(number) = value else {
        return Err(expected_number(value));
    };
    let number = number
        .as_f64()
        .ok_or_else(|| "Invalid input: expected int, received number".to_owned())?;
    if number.fract() != 0.0 {
        return Err("Invalid input: expected int, received number".to_owned());
    }
    if number < 1.0 {
        return Err("Too small: expected number to be >=1".to_owned());
    }
    Ok(Some(number as i64))
}

fn feature_status(args: &Args, field: &str) -> Result<Option<String>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(Value::String(value))
            if matches!(value.as_str(), "planned" | "in_progress" | "done") =>
        {
            Ok(Some(value.clone()))
        }
        Some(_) => Err(FEATURE_STATUS_MESSAGE.to_owned()),
    }
}

fn push<T>(issues: &mut Vec<String>, field: &str, result: Result<T, String>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(issue) => {
            issues.push(format!("{field}: {issue}"));
            None
        }
    }
}

pub fn add_relation(args: &Args) -> Result<AddRelationArgs, Vec<String>> {
    let mut issues = Vec::new();
    let blocked = push(&mut issues, "blocked", issue_key(args, "blocked"));
    let blocking = push(&mut issues, "blocking", issue_key(args, "blocking"));
    match (blocked, blocking) {
        (Some(blocked), Some(blocking)) => Ok(AddRelationArgs { blocked, blocking }),
        _ => Err(issues),
    }
}

pub fn claim_next(args: &Args) -> Result<ClaimNextArgs, Vec<String>> {
    let mut issues = Vec::new();
    let project = push(
        &mut issues,
        "project",
        optional_project_key(args, "project"),
    );
    match project {
        Some(project) => Ok(ClaimNextArgs { project }),
        None => Err(issues),
    }
}

pub fn comment(args: &Args) -> Result<CommentArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    let body = push(
        &mut issues,
        "body",
        bounded_string(args, "body", Some(1), None),
    );
    match (key, body) {
        (Some(key), Some(body)) => Ok(CommentArgs { key, body }),
        _ => Err(issues),
    }
}

pub fn create_feature(args: &Args) -> Result<CreateFeatureArgs, Vec<String>> {
    let mut issues = Vec::new();
    let project = push(&mut issues, "project", project_key(args, "project"));
    let title = push(
        &mut issues,
        "title",
        bounded_string(args, "title", Some(1), Some(200)),
    );
    let description = push(
        &mut issues,
        "description",
        optional_string(args, "description"),
    );
    match (project, title, description) {
        (Some(project), Some(title), Some(description)) => Ok(CreateFeatureArgs {
            project,
            title,
            description,
        }),
        _ => Err(issues),
    }
}

pub fn create_issue(args: &Args) -> Result<CreateIssueArgs, Vec<String>> {
    let mut issues = Vec::new();
    let project = push(&mut issues, "project", project_key(args, "project"));
    let title = push(
        &mut issues,
        "title",
        bounded_string(args, "title", Some(1), Some(500)),
    );
    let description = push(
        &mut issues,
        "description",
        optional_string(args, "description"),
    );
    let priority = push(&mut issues, "priority", priority(args, "priority"));
    let parent = push(&mut issues, "parent", optional_issue_key(args, "parent"));
    let feature = push(&mut issues, "feature", feature_number(args, "feature"));
    match (project, title, description, priority, parent, feature) {
        (
            Some(project),
            Some(title),
            Some(description),
            Some(priority),
            Some(parent),
            Some(feature),
        ) => Ok(CreateIssueArgs {
            project,
            title,
            description,
            priority,
            parent,
            feature,
        }),
        _ => Err(issues),
    }
}

pub fn get_issue(args: &Args) -> Result<GetIssueArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    match key {
        Some(key) => Ok(GetIssueArgs { key }),
        None => Err(issues),
    }
}

pub fn list_features(args: &Args) -> Result<ListFeaturesArgs, Vec<String>> {
    let mut issues = Vec::new();
    let project = push(&mut issues, "project", project_key(args, "project"));
    let status = push(&mut issues, "status", feature_status(args, "status"));
    match (project, status) {
        (Some(project), Some(status)) => Ok(ListFeaturesArgs { project, status }),
        _ => Err(issues),
    }
}

pub fn list_ready(args: &Args) -> Result<ListReadyArgs, Vec<String>> {
    let mut issues = Vec::new();
    let project = push(
        &mut issues,
        "project",
        optional_project_key(args, "project"),
    );
    match project {
        Some(project) => Ok(ListReadyArgs { project }),
        None => Err(issues),
    }
}

pub fn mark_blocked(args: &Args) -> Result<MarkBlockedArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    let reason = push(
        &mut issues,
        "reason",
        bounded_string(args, "reason", Some(1), None),
    );
    match (key, reason) {
        (Some(key), Some(reason)) => Ok(MarkBlockedArgs { key, reason }),
        _ => Err(issues),
    }
}

pub fn release_claim(args: &Args) -> Result<ReleaseClaimArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    match key {
        Some(key) => Ok(ReleaseClaimArgs { key }),
        None => Err(issues),
    }
}

pub fn remove_relation(args: &Args) -> Result<RemoveRelationArgs, Vec<String>> {
    let mut issues = Vec::new();
    let blocked = push(&mut issues, "blocked", issue_key(args, "blocked"));
    let blocking = push(&mut issues, "blocking", issue_key(args, "blocking"));
    match (blocked, blocking) {
        (Some(blocked), Some(blocking)) => Ok(RemoveRelationArgs { blocked, blocking }),
        _ => Err(issues),
    }
}

pub fn submit_for_review(args: &Args) -> Result<SubmitForReviewArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    let summary = push(
        &mut issues,
        "summary",
        bounded_string(args, "summary", Some(1), None),
    );
    match (key, summary) {
        (Some(key), Some(summary)) => Ok(SubmitForReviewArgs { key, summary }),
        _ => Err(issues),
    }
}
