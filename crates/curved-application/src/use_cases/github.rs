//! GitHub webhook use case. Ported from `src/application/github.ts`.

use curved_domain::{ErrorCode, Issue, Status, issue_key_from_text};
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::ports::Ports;
use crate::use_cases::issues::{MoveIssueInput, move_issue};
use crate::use_cases::map_port;

/// Narrows an unknown JSON value to a plain object, or null when it is not one.
fn record(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    value.as_object()
}

fn is_true(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

/// The status a pull request action targets, or None when it moves nothing.
fn target_for_action(
    action: Option<&str>,
    merged: Option<&Value>,
    draft: Option<&Value>,
) -> Option<Status> {
    match action {
        Some("opened" | "reopened") => {
            if is_true(draft) {
                None
            } else {
                Some(Status::InReview)
            }
        }
        Some("ready_for_review") => Some(Status::InReview),
        Some("closed") => {
            if is_true(merged) {
                Some(Status::Done)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Renders a JSON number the way JavaScript's template interpolation does.
fn js_number(value: &Value) -> Option<String> {
    let Value::Number(number) = value else {
        return None;
    };
    if let Some(integer) = number.as_i64() {
        return Some(integer.to_string());
    }
    if let Some(integer) = number.as_u64() {
        return Some(integer.to_string());
    }
    number.as_f64().map(|float| format!("{float}"))
}

/// Applies a GitHub `pull_request` event to the matching issue. Returns None for
/// anything ignored, including replays: re-moving to the same status is an
/// illegal transition, so it resolves to None instead of an error.
pub async fn apply_pull_request_event(
    ports: &dyn Ports,
    event: Option<&str>,
    payload: &Value,
) -> AppResult<Option<Issue>> {
    if event != Some("pull_request") {
        return Ok(None);
    }
    let Some(body) = record(payload) else {
        return Ok(None);
    };
    let Some(pull_request) = body.get("pull_request").and_then(record) else {
        return Ok(None);
    };
    let top_action = body.get("action").and_then(Value::as_str);
    let nested_action = pull_request.get("action").and_then(Value::as_str);
    let action = top_action.or(nested_action);
    let Some(to) = target_for_action(
        action,
        pull_request.get("merged"),
        pull_request.get("draft"),
    ) else {
        return Ok(None);
    };

    let head = pull_request.get("head").and_then(record);
    let ref_text = head
        .and_then(|head| head.get("ref"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let title_text = pull_request
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(key) = issue_key_from_text(ref_text).or_else(|| issue_key_from_text(title_text))
    else {
        return Ok(None);
    };

    let existing = ports
        .reader()
        .issues()
        .find_by_key(&key)
        .await
        .map_err(map_port)?;
    if existing.is_some_and(|issue| issue.is_spec) {
        return Ok(None);
    }

    let number = body
        .get("number")
        .and_then(js_number)
        .or_else(|| pull_request.get("number").and_then(js_number));
    let action = action.unwrap_or_default();
    let summary = match number {
        Some(number) => format!("pull request #{number} {action}"),
        None => format!("pull request {action}"),
    };

    match move_issue(
        ports,
        MoveIssueInput {
            key,
            to: to.as_str().to_owned(),
            actor: Some("git".to_owned()),
            agent: None,
            body: Some(summary),
        },
    )
    .await
    {
        Ok(issue) => Ok(Some(issue)),
        Err(AppError::Service(error))
            if matches!(
                error.code,
                ErrorCode::NotFound | ErrorCode::IllegalTransition | ErrorCode::ForbiddenTransition
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
