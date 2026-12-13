//! Tool dispatch: validation, then agent resolution, then the shared use case.
//!
//! Nothing here reimplements a domain rule: every call lands on the same
//! `curved_application` use case the CLI and HTTP adapters call. The only MCP
//! decisions are ordering (unknown tool, then validation, then auth, then the
//! service), the error text shape, and the agent identity read from the token.

use curved_application::error::{AppError, AppResult};
use curved_application::ports::Ports;
use curved_application::use_cases::{
    agents, blocking, comments, features, issues, queue, relations,
};
use curved_domain::{Feature, Issue, IssueEvent, IssueRef, js_trim};
use rmcp::ErrorData;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;

use crate::validate::{self, Args};

const NOT_AUTHENTICATED_HINT: &str = "not_authenticated: no agent token: set CURVED_AGENT_TOKEN to a token created with \"curved agent add <name>\"";

/// Shapes passed back to the client. They mirror the TypeScript payloads: a
/// timeline keeps `issue`/`events`/`children`, the queue keeps `ready`/`busy`,
/// and the feature list is wrapped in `features`.
#[derive(Serialize)]
struct TimelinePayload {
    issue: Issue,
    events: Vec<IssueEvent>,
    children: Vec<IssueRef>,
}

fn timeline_payload(
    timeline: curved_application::use_cases::issues::IssueTimeline,
) -> TimelinePayload {
    TimelinePayload {
        issue: timeline.issue,
        events: timeline.events,
        children: timeline.children,
    }
}

#[derive(Serialize)]
struct ReadyQueuePayload {
    ready: Vec<Issue>,
    busy: Vec<String>,
}

#[derive(Serialize)]
struct FeaturesPayload {
    features: Vec<Feature>,
}

fn text_result(text: String, is_error: bool) -> CallToolResult {
    let content = vec![ContentBlock::text(text)];
    let mut result = if is_error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    };
    // The TypeScript server omits `isError` on success and never sends
    // `resultType` to a legacy peer. rmcp strips the discriminator itself on
    // the way out; clear both here so the value is right before it is shaped.
    if !is_error {
        result.is_error = None;
    }
    result.result_type = None;
    result
}

/// Pretty-prints the payload into one text block, exactly like
/// `JSON.stringify(payload, null, 2)`.
fn finish<T: Serialize>(result: AppResult<T>) -> CallToolResult {
    match result {
        Ok(payload) => match serde_json::to_string_pretty(&payload) {
            Ok(text) => text_result(text, false),
            Err(error) => text_result(error.to_string(), true),
        },
        Err(error) => failure(error),
    }
}

fn failure(error: AppError) -> CallToolResult {
    text_result(failure_text(&error), true)
}

fn failure_text(error: &AppError) -> String {
    match error {
        AppError::Service(error) => format!("{}: {}", error.code.as_str(), error.message),
        // A bug rather than a service failure: surface the raw message so the
        // transport can report it, as the TypeScript wrapper rethrows.
        AppError::Internal(error) => error.to_string(),
    }
}

fn validation_error(name: &str, issues: &[String]) -> CallToolResult {
    text_result(
        format!(
            "Input validation error: Invalid arguments for tool {name}: {}",
            issues.join(", ")
        ),
        true,
    )
}

/// Resolves the agent named by `CURVED_AGENT_TOKEN`. The token string is fixed
/// at startup, but the agent row is looked up on every call so deleting the
/// agent starts failing calls. The error is the tool-error text.
async fn resolve_agent(ports: &dyn Ports, token: &str) -> Result<String, String> {
    let trimmed = js_trim(token);
    if trimmed.is_empty() {
        return Err(NOT_AUTHENTICATED_HINT.to_owned());
    }
    let store = ports.reader();
    match agents::authenticate_agent(store.as_ref(), trimmed).await {
        Ok(agent) => Ok(agent.name),
        Err(error) => Err(failure_text(&error)),
    }
}

/// Runs one `tools/call`. An unknown tool is a JSON-RPC `-32602` error rather
/// than a tool result, and every other failure is a tool result.
pub async fn dispatch(
    name: &str,
    args: &Args,
    ports: &dyn Ports,
    token: &str,
) -> Result<CallToolResult, ErrorData> {
    macro_rules! tool {
        ($validator:path, |$input:ident, $agent:ident| $body:expr) => {{
            let $input = match $validator(args) {
                Ok(input) => input,
                Err(issues) => return Ok(validation_error(name, &issues)),
            };
            let $agent = match resolve_agent(ports, token).await {
                Ok(agent) => agent,
                Err(text) => return Ok(text_result(text, true)),
            };
            let outcome = ($body).await;
            Ok(finish(outcome))
        }};
    }

    match name {
        "add_relation" => tool!(validate::add_relation, |input, agent| {
            relations::add_relation(
                ports,
                relations::AddRelationInput {
                    blocked: input.blocked,
                    blocking: input.blocking,
                    actor: Some("agent".to_owned()),
                    agent: Some(agent),
                },
            )
        }),
        "claim_next" => tool!(validate::claim_next, |input, agent| async move {
            let issue = queue::claim_next(
                ports,
                &queue::ClaimNextOptions {
                    project: input.project,
                },
                &agent,
            )
            .await?;
            let store = ports.reader();
            let timeline = issues::get_issue_timeline(
                store.as_ref(),
                &issue.key,
                Some("agent"),
                Some(agent.as_str()),
            )
            .await?;
            Ok(timeline_payload(timeline))
        }),
        "comment" => tool!(
            validate::comment,
            |input, agent| comments::comment_on_issue(
                ports,
                comments::CommentInput {
                    key: input.key,
                    body: input.body,
                    actor: Some("agent".to_owned()),
                    agent: Some(agent),
                },
            )
        ),
        "create_feature" => tool!(validate::create_feature, |input, agent| {
            features::create_feature(
                ports,
                features::CreateFeatureInput {
                    project: input.project,
                    title: input.title,
                    description: input.description,
                    actor: Some("agent".to_owned()),
                    agent: Some(agent),
                },
            )
        }),
        "create_issue" => tool!(validate::create_issue, |input, agent| {
            // The TypeScript handler resolves the agent but discards the name:
            // the `created` event carries the actor type only.
            let _ = agent;
            issues::create_issue(
                ports,
                issues::CreateIssueInput {
                    project: input.project,
                    title: input.title,
                    description: input.description,
                    priority: input.priority,
                    status: None,
                    parent: input.parent,
                    spec: false,
                    feature: input.feature,
                    actor: Some("agent".to_owned()),
                },
            )
        }),
        "get_issue" => tool!(validate::get_issue, |input, agent| async move {
            let store = ports.reader();
            let timeline = issues::get_issue_timeline(
                store.as_ref(),
                &input.key,
                Some("agent"),
                Some(agent.as_str()),
            )
            .await?;
            Ok(timeline_payload(timeline))
        }),
        "list_features" => tool!(validate::list_features, |input, agent| async move {
            // Reading features needs no actor, but the TypeScript handler still
            // authenticates before doing it.
            let _ = agent;
            let store = ports.reader();
            let features = features::list_features(
                store.as_ref(),
                features::ListFeaturesInput {
                    project: input.project,
                    status: input.status,
                },
            )
            .await?;
            Ok(FeaturesPayload { features })
        }),
        "list_ready" => tool!(validate::list_ready, |input, agent| async move {
            let store = ports.reader();
            let queue = queue::list_ready(
                store.as_ref(),
                &queue::ListReadyOptions {
                    project: input.project,
                },
                Some("agent"),
                Some(agent.as_str()),
            )
            .await?;
            Ok(ReadyQueuePayload {
                ready: queue.ready,
                busy: queue.busy,
            })
        }),
        "mark_blocked" => tool!(
            validate::mark_blocked,
            |input, agent| blocking::block_issue(
                ports,
                blocking::BlockIssueInput {
                    key: input.key,
                    agent,
                    reason: input.reason,
                },
            )
        ),
        "release_claim" => tool!(
            validate::release_claim,
            |input, agent| queue::release_claim(
                ports,
                queue::ReleaseClaimInput {
                    key: input.key,
                    agent,
                },
            )
        ),
        "remove_relation" => tool!(validate::remove_relation, |input, agent| {
            relations::remove_relation(
                ports,
                relations::RemoveRelationInput {
                    blocked: input.blocked,
                    blocking: input.blocking,
                    actor: Some("agent".to_owned()),
                    agent: Some(agent),
                },
            )
        }),
        "submit_for_review" => tool!(validate::submit_for_review, |input, agent| {
            queue::submit_for_review(
                ports,
                queue::SubmitForReviewInput {
                    key: input.key,
                    agent,
                    summary: input.summary,
                },
            )
        }),
        _ => Err(ErrorData::invalid_params(
            format!("Tool {name} not found"),
            None,
        )),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn success_is_pretty_json_without_is_error_or_result_type() {
        let result = finish(Ok::<_, AppError>(json!({"ok": true})));
        assert_eq!(result.is_error, None);
        assert_eq!(result.result_type, None);
        let block = result.content.first().expect("one content block");
        assert_eq!(
            block.as_text().map(|text| text.text.as_str()),
            Some("{\n  \"ok\": true\n}")
        );

        // rmcp strips the discriminator again on the way out for a legacy peer;
        // assert our result survives that unchanged.
        let mut shaped = rmcp::model::ServerResult::CallToolResult(result.clone());
        shaped.strip_result_type_for_legacy_peer();
        let value = serde_json::to_value(&shaped).expect("serializable result");
        assert!(value.get("resultType").is_none());
        assert!(value.get("isError").is_none());
        assert!(value.get("structuredContent").is_none());
    }

    #[test]
    fn service_failure_keeps_is_error_true_and_code_prefix() {
        let result = finish::<()>(Err(AppError::Service(curved_domain::ServiceError::new(
            curved_domain::ErrorCode::NotFound,
            "project \"ZZZ\" not found",
        ))));
        assert_eq!(result.is_error, Some(true));
        assert_eq!(result.result_type, None);
        let block = result.content.first().expect("one content block");
        assert_eq!(
            block.as_text().map(|text| text.text.as_str()),
            Some("not_found: project \"ZZZ\" not found")
        );
    }

    #[test]
    fn validation_failure_wraps_every_field_issue() {
        let result = validation_error(
            "add_relation",
            &[
                "blocked: issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$".to_owned(),
                "blocking: Invalid input: expected string, received undefined".to_owned(),
            ],
        );
        assert_eq!(result.is_error, Some(true));
        let block = result.content.first().expect("one content block");
        assert_eq!(
            block.as_text().map(|text| text.text.as_str()),
            Some(
                "Input validation error: Invalid arguments for tool add_relation: blocked: issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$, blocking: Invalid input: expected string, received undefined"
            )
        );
    }
}
