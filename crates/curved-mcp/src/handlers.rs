//! Tool dispatch: validation, then authentication, then the shared use case.
//!
//! Nothing here reimplements a domain rule: every call lands on the same
//! `curved_application` use case the CLI and HTTP adapters call. The only MCP
//! decisions are ordering (unknown tool, then validation, then auth, then the
//! service), the error text shape, and the credential resolution for stdio.

use curved_application::auth::AuthContext;
use curved_application::error::{AppError, AppResult};
use curved_application::ports::Ports;
use curved_application::use_cases::{
    blocking, comments, features, issues, labels, projects, queue, relations,
};
use curved_domain::{
    ErrorCode, Feature, Issue, IssueEvent, IssueRef, ProjectWithProgress, ServiceError, js_trim,
    validate_feature_number,
};
use rmcp::ErrorData;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;

use crate::validate::{self, Args};

const NOT_AUTHENTICATED_HINT: &str = "not_authenticated: no agent token: set CURVED_AGENT_TOKEN to a token created with \"curved agent add <name>\"";

/// How the call's identity is obtained. HTTP requests carry a context the
/// `/mcp` guard already resolved; stdio resolves its fixed credential on every
/// call so deleting an agent starts failing calls.
pub(crate) enum RequestAuth<'a> {
    Resolved(Option<&'a AuthContext>),
    Fixed {
        agent_token: &'a str,
        ui_token: &'a str,
    },
}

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

#[derive(Serialize)]
struct ProjectPayload {
    project: ProjectWithProgress,
}

#[derive(Serialize)]
struct ProjectsPayload {
    projects: Vec<ProjectWithProgress>,
}

#[derive(Serialize)]
struct IssuesPayload {
    issues: Vec<Issue>,
}

#[derive(Serialize)]
struct DeletedProjectPayload {
    key: String,
}

#[derive(Serialize)]
struct ActorPayload {
    #[serde(rename = "type")]
    kind: &'static str,
    name: Option<String>,
}

#[derive(Serialize)]
struct MePayload {
    actor: ActorPayload,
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

/// Resolves the stdio credential. A configured UI token authenticates as the
/// human operator; otherwise the fixed agent token is looked up on each call.
/// The empty environment keeps the historical agent-token hint text.
async fn resolve_fixed(
    ports: &dyn Ports,
    agent_token: &str,
    ui_token: &str,
) -> Result<AuthContext, String> {
    let ui_token = js_trim(ui_token);
    if !ui_token.is_empty() {
        return curved_crypto::resolve_credential(ports, ui_token, ui_token)
            .await
            .map_err(|error| failure_text(&error));
    }
    let agent_token = js_trim(agent_token);
    if agent_token.is_empty() {
        return Err(NOT_AUTHENTICATED_HINT.to_owned());
    }
    curved_crypto::resolve_credential(ports, "", agent_token)
        .await
        .map_err(|error| failure_text(&error))
}

async fn resolve_auth(ports: &dyn Ports, auth: &RequestAuth<'_>) -> Result<AuthContext, String> {
    match auth {
        RequestAuth::Resolved(Some(auth)) => Ok((*auth).clone()),
        RequestAuth::Resolved(None) => Err(failure_text(&AppError::Service(ServiceError::new(
            ErrorCode::NotAuthenticated,
            "authentication required",
        )))),
        RequestAuth::Fixed {
            agent_token,
            ui_token,
        } => resolve_fixed(ports, agent_token, ui_token).await,
    }
}

/// Runs one `tools/call`. An unknown tool is a JSON-RPC `-32602` error rather
/// than a tool result, and every other failure is a tool result.
pub async fn dispatch(
    name: &str,
    args: &Args,
    ports: &dyn Ports,
    request_auth: RequestAuth<'_>,
) -> Result<CallToolResult, ErrorData> {
    macro_rules! tool {
        ($validator:path, |$input:ident, $auth:ident| $body:expr) => {{
            let $input = match $validator(args) {
                Ok(input) => input,
                Err(issues) => return Ok(validation_error(name, &issues)),
            };
            let $auth = match resolve_auth(ports, &request_auth).await {
                Ok(auth) => auth,
                Err(text) => return Ok(text_result(text, true)),
            };
            let outcome = ($body).await;
            Ok(finish(outcome))
        }};
    }

    match name {
        "add_relation" => tool!(validate::add_relation, |input, auth| {
            relations::add_relation(
                ports,
                relations::AddRelationInput {
                    blocked: input.blocked,
                    blocking: input.blocking,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
        }),
        "claim_next" => tool!(validate::claim_next, |input, auth| async move {
            let agent = auth.require_agent()?;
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
                Some(auth.service_actor.as_str()),
                Some(agent.as_str()),
            )
            .await?;
            Ok(timeline_payload(timeline))
        }),
        "comment" => tool!(validate::comment, |input, auth| comments::comment_on_issue(
            ports,
            comments::CommentInput {
                key: input.key,
                body: input.body,
                actor: Some(auth.service_actor.as_str().to_owned()),
                agent: auth.agent_name.clone(),
            },
        )),
        "create_feature" => tool!(validate::create_feature, |input, auth| {
            features::create_feature(
                ports,
                features::CreateFeatureInput {
                    project: input.project,
                    title: input.title,
                    description: input.description,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
        }),
        "create_issue" => tool!(validate::create_issue, |input, auth| {
            issues::create_issue(
                ports,
                issues::CreateIssueInput {
                    project: input.project,
                    title: input.title,
                    description: input.description,
                    priority: input.priority,
                    status: input.status,
                    parent: input.parent,
                    spec: input.spec.unwrap_or(false),
                    feature: input.feature,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                },
            )
        }),
        "get_issue" => tool!(validate::get_issue, |input, auth| async move {
            let store = ports.reader();
            let timeline = issues::get_issue_timeline(
                store.as_ref(),
                &input.key,
                Some(auth.service_actor.as_str()),
                auth.agent_name.as_deref(),
            )
            .await?;
            Ok(timeline_payload(timeline))
        }),
        "list_features" => tool!(validate::list_features, |input, auth| async move {
            // Reading features needs no actor, but the tool still authenticates
            // before doing it.
            let _ = auth;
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
        "list_ready" => tool!(validate::list_ready, |input, auth| async move {
            let store = ports.reader();
            let queue = queue::list_ready(
                store.as_ref(),
                &queue::ListReadyOptions {
                    project: input.project,
                },
                Some(auth.service_actor.as_str()),
                auth.agent_name.as_deref(),
            )
            .await?;
            Ok(ReadyQueuePayload {
                ready: queue.ready,
                busy: queue.busy,
            })
        }),
        "mark_blocked" => tool!(validate::mark_blocked, |input, auth| async move {
            let agent = auth.require_agent()?;
            blocking::block_issue(
                ports,
                blocking::BlockIssueInput {
                    key: input.key,
                    agent,
                    reason: input.reason,
                },
            )
            .await
        }),
        "release_claim" => tool!(validate::release_claim, |input, auth| async move {
            let agent = auth.require_agent()?;
            queue::release_claim(
                ports,
                queue::ReleaseClaimInput {
                    key: input.key,
                    agent,
                },
            )
            .await
        }),
        "remove_relation" => tool!(validate::remove_relation, |input, auth| {
            relations::remove_relation(
                ports,
                relations::RemoveRelationInput {
                    blocked: input.blocked,
                    blocking: input.blocking,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
        }),
        "submit_for_review" => tool!(validate::submit_for_review, |input, auth| async move {
            let agent = auth.require_agent()?;
            queue::submit_for_review(
                ports,
                queue::SubmitForReviewInput {
                    key: input.key,
                    agent,
                    summary: input.summary,
                },
            )
            .await
        }),
        "create_project" => tool!(validate::create_project, |input, auth| async move {
            auth.require_human()?;
            let store = ports.reader();
            projects::create_project(
                store.as_ref(),
                projects::CreateProjectInput {
                    key: input.key,
                    name: input.name,
                    summary: input.summary,
                    description: input.description,
                    status: input.status,
                    priority: input.priority.flatten(),
                    start_date: input.start_date.flatten(),
                    target_date: input.target_date.flatten(),
                },
            )
            .await
        }),
        "delete_project" => tool!(validate::delete_project, |input, auth| async move {
            auth.require_human()?;
            let deleted = projects::delete_project(
                ports,
                projects::DeleteProjectInput {
                    key: input.key,
                    confirm_key: input.confirm_key,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
            .await?;
            Ok(DeletedProjectPayload { key: deleted.key })
        }),
        "get_me" => tool!(validate::get_me, |_input, auth| async move {
            Ok(MePayload {
                actor: ActorPayload {
                    kind: auth.actor.type_name(),
                    name: auth.actor.name.clone(),
                },
            })
        }),
        "get_project" => tool!(validate::get_project, |input, auth| async move {
            let _ = auth;
            let store = ports.reader();
            let project = projects::get_project(store.as_ref(), &input.key).await?;
            Ok(ProjectPayload { project })
        }),
        "list_issues" => tool!(validate::list_issues, |input, auth| async move {
            let store = ports.reader();
            let issues = issues::list_issues(
                store.as_ref(),
                Some(issues::ListIssuesOptions {
                    project: input.project,
                    status: input.status,
                    feature: input.feature.map(|feature| feature.to_string()),
                }),
                Some(auth.service_actor.as_str()),
                auth.agent_name.as_deref(),
            )
            .await?;
            Ok(IssuesPayload { issues })
        }),
        "list_projects" => tool!(validate::list_projects, |input, auth| async move {
            let _ = auth;
            let store = ports.reader();
            let projects = projects::list_projects(
                store.as_ref(),
                Some(projects::ListProjectsOptions {
                    include_archived: input.include_archived.unwrap_or(false),
                }),
            )
            .await?;
            Ok(ProjectsPayload { projects })
        }),
        "move_feature" => tool!(validate::move_feature, |input, auth| async move {
            auth.require_human()?;
            validate_feature_number(input.number).map_err(AppError::Service)?;
            let number = i32::try_from(input.number).map_err(|_| {
                AppError::internal("feature number exceeds the int4 feature-number column")
            })?;
            features::move_feature(
                ports,
                features::MoveFeatureInput {
                    project: input.project,
                    number,
                    status: input.status,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
            .await
        }),
        "move_issue" => tool!(validate::move_issue, |input, auth| {
            issues::move_issue(
                ports,
                issues::MoveIssueInput {
                    key: input.key,
                    to: input.to,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                    body: input.body,
                },
            )
        }),
        "set_issue_labels" => tool!(validate::set_issue_labels, |input, auth| async move {
            auth.require_human()?;
            labels::set_issue_labels(
                ports,
                labels::SetIssueLabelsInput {
                    key: input.key,
                    labels: input.labels,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
            .await
        }),
        "unblock_issue" => tool!(validate::unblock_issue, |input, auth| async move {
            auth.require_human()?;
            blocking::unblock_issue(
                ports,
                blocking::UnblockIssueInput {
                    key: input.key,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
            .await
        }),
        "update_issue" => tool!(validate::update_issue, |input, auth| async move {
            auth.require_human()?;
            issues::update_issue(
                ports,
                issues::UpdateIssueInput {
                    key: input.key,
                    title: input.title,
                    description: input.description,
                    priority: input.priority,
                    spec: input.spec,
                    parent: input.parent,
                    feature: input.feature,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
            .await
        }),
        "update_project" => tool!(validate::update_project, |input, auth| async move {
            auth.require_human()?;
            projects::update_project(
                ports,
                projects::UpdateProjectInput {
                    key: input.key,
                    name: input.name,
                    summary: input.summary,
                    description: input.description,
                    status: input.status,
                    priority: input.priority,
                    start_date: input.start_date,
                    target_date: input.target_date,
                    archived: input.archived,
                    actor: Some(auth.service_actor.as_str().to_owned()),
                    agent: auth.agent_name.clone(),
                },
            )
            .await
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
