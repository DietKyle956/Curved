//! Explicit per-tool validation over the raw `arguments` object.
//!
//! This reproduces zod 4.6.7's observable behaviour instead of deriving a
//! validator: fields are checked in schema declaration order, every failing
//! field is reported, unknown keys are stripped, `minLength`/`maxLength` count
//! Unicode code points, and the messages are the pinned zod wording. The
//! `null` case is a type error for ordinary optionals because an explicit
//! `null` is not an absent optional field; fields whose schema allows null
//! (update_issue.parent/feature, project priority/dates) use dedicated
//! nullable helpers that distinguish absent, null, and a value.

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
    pub status: Option<String>,
    pub spec: Option<bool>,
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

pub struct CreateProjectArgs {
    pub key: String,
    pub name: String,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<Option<i64>>,
    pub start_date: Option<Option<String>>,
    pub target_date: Option<Option<String>>,
}

pub struct DeleteProjectArgs {
    pub key: String,
    pub confirm_key: String,
}

pub struct GetMeArgs;

pub struct GetProjectArgs {
    pub key: String,
}

pub struct ListIssuesArgs {
    pub project: Option<String>,
    pub status: Option<String>,
    pub feature: Option<i64>,
}

pub struct ListProjectsArgs {
    pub include_archived: Option<bool>,
}

pub struct MoveFeatureArgs {
    pub project: String,
    pub number: i64,
    pub status: String,
}

pub struct MoveIssueArgs {
    pub key: String,
    pub to: String,
    pub body: Option<String>,
}

pub struct SetIssueLabelsArgs {
    pub key: String,
    pub labels: Vec<String>,
}

pub struct UnblockIssueArgs {
    pub key: String,
}

pub struct UpdateIssueArgs {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub spec: Option<bool>,
    pub parent: Option<Option<String>>,
    pub feature: Option<Option<i64>>,
}

pub struct UpdateProjectArgs {
    pub key: String,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<Option<i64>>,
    pub start_date: Option<Option<String>>,
    pub target_date: Option<Option<String>>,
    pub archived: Option<bool>,
}

const PROJECT_KEY_MESSAGE: &str = "project key must match ^[A-Z][A-Z0-9]{1,9}$";
const ISSUE_KEY_MESSAGE: &str = "issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$";
const ISSUE_STATUS_MESSAGE: &str =
    r#"Invalid option: expected one of "backlog"|"todo"|"in_progress"|"in_review"|"done""#;
const PROJECT_STATUS_MESSAGE: &str = r#"Invalid option: expected one of "backlog"|"planned"|"in_progress"|"paused"|"completed"|"canceled""#;
const FEATURE_STATUS_MESSAGE: &str =
    r#"Invalid option: expected one of "planned"|"in_progress"|"done""#;
const ISSUE_STATUSES: [&str; 5] = ["backlog", "todo", "in_progress", "in_review", "done"];
const PROJECT_STATUSES: [&str; 6] = [
    "backlog",
    "planned",
    "in_progress",
    "paused",
    "completed",
    "canceled",
];
const FEATURE_STATUSES: [&str; 3] = ["planned", "in_progress", "done"];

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

fn missing_number() -> String {
    "Invalid input: expected number, received undefined".to_owned()
}

fn missing_array() -> String {
    "Invalid input: expected array, received undefined".to_owned()
}

fn expected_boolean(value: &Value) -> String {
    format!(
        "Invalid input: expected boolean, received {}",
        received_type(value)
    )
}

fn expected_array(value: &Value) -> String {
    format!(
        "Invalid input: expected array, received {}",
        received_type(value)
    )
}

fn optional_boolean(args: &Args, field: &str) -> Result<Option<bool>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(value) => Err(expected_boolean(value)),
    }
}

fn nullable_string(args: &Args, field: &str) -> Result<Option<Option<String>>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(value)) => Ok(Some(Some(value.clone()))),
        Some(value) => Err(expected_string(value)),
    }
}

fn string_array(args: &Args, field: &str) -> Result<Vec<String>, String> {
    let Some(value) = args.get(field) else {
        return Err(missing_array());
    };
    let Value::Array(items) = value else {
        return Err(expected_array(value));
    };
    let mut labels = Vec::with_capacity(items.len());
    for item in items {
        let Value::String(label) = item else {
            return Err(expected_string(item));
        };
        labels.push(label.clone());
    }
    Ok(labels)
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

fn nullable_issue_key(args: &Args, field: &str) -> Result<Option<Option<String>>, String> {
    match nullable_string(args, field)? {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(value)) if is_issue_key(&value) => Ok(Some(Some(value))),
        Some(Some(_)) => Err(ISSUE_KEY_MESSAGE.to_owned()),
    }
}

/// A bounded string: type, then `minLength`, then `maxLength`, each counting
/// Unicode code points exactly as zod does.
fn bounded_value(
    value: String,
    minimum: Option<usize>,
    maximum: Option<usize>,
) -> Result<String, String> {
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

fn bounded_string(
    args: &Args,
    field: &str,
    minimum: Option<usize>,
    maximum: Option<usize>,
) -> Result<String, String> {
    let value = required_string(args, field)?;
    bounded_value(value, minimum, maximum)
}

fn optional_bounded_string(
    args: &Args,
    field: &str,
    minimum: Option<usize>,
    maximum: Option<usize>,
) -> Result<Option<String>, String> {
    let Some(value) = optional_string(args, field)? else {
        return Ok(None);
    };
    bounded_value(value, minimum, maximum).map(Some)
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
fn feature_number_value(value: &Value) -> Result<i64, String> {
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
    Ok(number as i64)
}

fn feature_number(args: &Args, field: &str) -> Result<Option<i64>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(value) => feature_number_value(value).map(Some),
    }
}

fn required_feature_number(args: &Args, field: &str) -> Result<i64, String> {
    let value = args.get(field).ok_or_else(missing_number)?;
    feature_number_value(value)
}

fn nullable_feature_number(args: &Args, field: &str) -> Result<Option<Option<i64>>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(value) => feature_number_value(value).map(|number| Some(Some(number))),
    }
}

fn nullable_priority(args: &Args, field: &str) -> Result<Option<Option<i64>>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(_) => priority(args, field).map(Some),
    }
}

fn enum_option(
    args: &Args,
    field: &str,
    allowed: &[&str],
    message: &str,
) -> Result<Option<String>, String> {
    match args.get(field) {
        None => Ok(None),
        Some(Value::String(value)) if allowed.contains(&value.as_str()) => Ok(Some(value.clone())),
        Some(_) => Err(message.to_owned()),
    }
}

fn required_enum(
    args: &Args,
    field: &str,
    allowed: &[&str],
    message: &str,
) -> Result<String, String> {
    match args.get(field) {
        Some(Value::String(value)) if allowed.contains(&value.as_str()) => Ok(value.clone()),
        _ => Err(message.to_owned()),
    }
}

fn feature_status(args: &Args, field: &str) -> Result<Option<String>, String> {
    enum_option(args, field, &FEATURE_STATUSES, FEATURE_STATUS_MESSAGE)
}

fn required_feature_status(args: &Args, field: &str) -> Result<String, String> {
    required_enum(args, field, &FEATURE_STATUSES, FEATURE_STATUS_MESSAGE)
}

fn issue_status(args: &Args, field: &str) -> Result<Option<String>, String> {
    enum_option(args, field, &ISSUE_STATUSES, ISSUE_STATUS_MESSAGE)
}

fn required_issue_status(args: &Args, field: &str) -> Result<String, String> {
    required_enum(args, field, &ISSUE_STATUSES, ISSUE_STATUS_MESSAGE)
}

fn project_status(args: &Args, field: &str) -> Result<Option<String>, String> {
    enum_option(args, field, &PROJECT_STATUSES, PROJECT_STATUS_MESSAGE)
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
    let status = push(&mut issues, "status", issue_status(args, "status"));
    let spec = push(&mut issues, "spec", optional_boolean(args, "spec"));
    match (
        project,
        title,
        description,
        priority,
        parent,
        feature,
        status,
        spec,
    ) {
        (
            Some(project),
            Some(title),
            Some(description),
            Some(priority),
            Some(parent),
            Some(feature),
            Some(status),
            Some(spec),
        ) => Ok(CreateIssueArgs {
            project,
            title,
            description,
            priority,
            parent,
            feature,
            status,
            spec,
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

pub fn create_project(args: &Args) -> Result<CreateProjectArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", project_key(args, "key"));
    let name = push(
        &mut issues,
        "name",
        bounded_string(args, "name", Some(1), Some(200)),
    );
    let summary = push(
        &mut issues,
        "summary",
        optional_bounded_string(args, "summary", None, Some(255)),
    );
    let description = push(
        &mut issues,
        "description",
        optional_bounded_string(args, "description", None, Some(20000)),
    );
    let status = push(&mut issues, "status", project_status(args, "status"));
    let priority = push(&mut issues, "priority", nullable_priority(args, "priority"));
    let start_date = push(&mut issues, "startDate", nullable_string(args, "startDate"));
    let target_date = push(
        &mut issues,
        "targetDate",
        nullable_string(args, "targetDate"),
    );
    match (
        key,
        name,
        summary,
        description,
        status,
        priority,
        start_date,
        target_date,
    ) {
        (
            Some(key),
            Some(name),
            Some(summary),
            Some(description),
            Some(status),
            Some(priority),
            Some(start_date),
            Some(target_date),
        ) => Ok(CreateProjectArgs {
            key,
            name,
            summary,
            description,
            status,
            priority,
            start_date,
            target_date,
        }),
        _ => Err(issues),
    }
}

pub fn delete_project(args: &Args) -> Result<DeleteProjectArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", project_key(args, "key"));
    let confirm_key = push(
        &mut issues,
        "confirmKey",
        required_string(args, "confirmKey"),
    );
    match (key, confirm_key) {
        (Some(key), Some(confirm_key)) => Ok(DeleteProjectArgs { key, confirm_key }),
        _ => Err(issues),
    }
}

pub fn get_me(_args: &Args) -> Result<GetMeArgs, Vec<String>> {
    Ok(GetMeArgs)
}

pub fn get_project(args: &Args) -> Result<GetProjectArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", project_key(args, "key"));
    match key {
        Some(key) => Ok(GetProjectArgs { key }),
        None => Err(issues),
    }
}

pub fn list_issues(args: &Args) -> Result<ListIssuesArgs, Vec<String>> {
    let mut issues = Vec::new();
    let project = push(
        &mut issues,
        "project",
        optional_project_key(args, "project"),
    );
    let status = push(&mut issues, "status", issue_status(args, "status"));
    let feature = push(&mut issues, "feature", feature_number(args, "feature"));
    match (project, status, feature) {
        (Some(project), Some(status), Some(feature)) => Ok(ListIssuesArgs {
            project,
            status,
            feature,
        }),
        _ => Err(issues),
    }
}

pub fn list_projects(args: &Args) -> Result<ListProjectsArgs, Vec<String>> {
    let mut issues = Vec::new();
    let include_archived = push(
        &mut issues,
        "includeArchived",
        optional_boolean(args, "includeArchived"),
    );
    match include_archived {
        Some(include_archived) => Ok(ListProjectsArgs { include_archived }),
        None => Err(issues),
    }
}

pub fn move_feature(args: &Args) -> Result<MoveFeatureArgs, Vec<String>> {
    let mut issues = Vec::new();
    let project = push(&mut issues, "project", project_key(args, "project"));
    let number = push(
        &mut issues,
        "number",
        required_feature_number(args, "number"),
    );
    let status = push(
        &mut issues,
        "status",
        required_feature_status(args, "status"),
    );
    match (project, number, status) {
        (Some(project), Some(number), Some(status)) => Ok(MoveFeatureArgs {
            project,
            number,
            status,
        }),
        _ => Err(issues),
    }
}

pub fn move_issue(args: &Args) -> Result<MoveIssueArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    let to = push(&mut issues, "to", required_issue_status(args, "to"));
    let body = push(&mut issues, "body", optional_string(args, "body"));
    match (key, to, body) {
        (Some(key), Some(to), Some(body)) => Ok(MoveIssueArgs { key, to, body }),
        _ => Err(issues),
    }
}

pub fn set_issue_labels(args: &Args) -> Result<SetIssueLabelsArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    let labels = push(&mut issues, "labels", string_array(args, "labels"));
    match (key, labels) {
        (Some(key), Some(labels)) => Ok(SetIssueLabelsArgs { key, labels }),
        _ => Err(issues),
    }
}

pub fn unblock_issue(args: &Args) -> Result<UnblockIssueArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    match key {
        Some(key) => Ok(UnblockIssueArgs { key }),
        None => Err(issues),
    }
}

pub fn update_issue(args: &Args) -> Result<UpdateIssueArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", issue_key(args, "key"));
    let title = push(
        &mut issues,
        "title",
        optional_bounded_string(args, "title", Some(1), Some(500)),
    );
    let description = push(
        &mut issues,
        "description",
        optional_string(args, "description"),
    );
    let priority = push(&mut issues, "priority", priority(args, "priority"));
    let spec = push(&mut issues, "spec", optional_boolean(args, "spec"));
    let parent = push(&mut issues, "parent", nullable_issue_key(args, "parent"));
    let feature = push(
        &mut issues,
        "feature",
        nullable_feature_number(args, "feature"),
    );
    match (key, title, description, priority, spec, parent, feature) {
        (
            Some(key),
            Some(title),
            Some(description),
            Some(priority),
            Some(spec),
            Some(parent),
            Some(feature),
        ) => Ok(UpdateIssueArgs {
            key,
            title,
            description,
            priority,
            spec,
            parent,
            feature,
        }),
        _ => Err(issues),
    }
}

pub fn update_project(args: &Args) -> Result<UpdateProjectArgs, Vec<String>> {
    let mut issues = Vec::new();
    let key = push(&mut issues, "key", project_key(args, "key"));
    let name = push(
        &mut issues,
        "name",
        optional_bounded_string(args, "name", Some(1), Some(200)),
    );
    let summary = push(
        &mut issues,
        "summary",
        optional_bounded_string(args, "summary", None, Some(255)),
    );
    let description = push(
        &mut issues,
        "description",
        optional_bounded_string(args, "description", None, Some(20000)),
    );
    let status = push(&mut issues, "status", project_status(args, "status"));
    let priority = push(&mut issues, "priority", nullable_priority(args, "priority"));
    let start_date = push(&mut issues, "startDate", nullable_string(args, "startDate"));
    let target_date = push(
        &mut issues,
        "targetDate",
        nullable_string(args, "targetDate"),
    );
    let archived = push(&mut issues, "archived", optional_boolean(args, "archived"));
    match (
        key,
        name,
        summary,
        description,
        status,
        priority,
        start_date,
        target_date,
        archived,
    ) {
        (
            Some(key),
            Some(name),
            Some(summary),
            Some(description),
            Some(status),
            Some(priority),
            Some(start_date),
            Some(target_date),
            Some(archived),
        ) => Ok(UpdateProjectArgs {
            key,
            name,
            summary,
            description,
            status,
            priority,
            start_date,
            target_date,
            archived,
        }),
        _ => Err(issues),
    }
}
