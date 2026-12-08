//! The `/api/issues` branches: the filtered issue list, one issue's timeline,
//! and the four writes this adapter owns (create, patch, label replacement,
//! unblock).
//!
//! Ported from `handleApi` (`src/adapters/http/app.ts:596-755`). The branch is
//! entered on the resource alone. Exactly one segment is the collection
//! (`app.ts:597-625`): GET lists and POST creates. Two segments with no action
//! are the detail (`app.ts:628-655`): GET reads the timeline and PATCH edits.
//! Three or more segments whose action is `labels` or `unblock` are the
//! remaining writes here (`app.ts:683-692`, `735-745`); Node keys those
//! branches on the action segment and ignores any deeper segments. Every other
//! three- or more-segment path is another slice of Node's issue writes
//! (`transition`, `comments`, `relations`, `block`, `release`), so the module
//! declines it and lets the dispatcher keep the constant route 404.
//!
//! Node's auth ordering is preserved exactly. The collection checks the method
//! before it resolves auth, so a non-GET/POST is the constant route 404
//! without a credential. The detail resolves auth before its method switch, so
//! an unauthenticated PATCH is a 401 and an authenticated one proceeds. The
//! three-segment actions resolve auth only inside a matched POST branch. Every
//! write that is human only calls `require_human` before it reads the body.
//!
//! Reads pass the reading actor through `issueContext`: the service actor
//! string plus the agent name when one is authenticated, never a synthesized
//! one. The use cases rebuild `allowedTransitions` per viewer, order the list
//! by project key then number, order events by id, children by number, labels
//! by name, and sort relations.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::blocking::{UnblockIssueInput, unblock_issue};
use curved_application::use_cases::issues::{
    CreateIssueInput, ListIssuesOptions, UpdateIssueInput, create_issue, get_issue_timeline,
    list_issues, update_issue,
};
use curved_application::use_cases::labels::{SetIssueLabelsInput, set_issue_labels};
use curved_domain::{Issue, IssueEvent, IssueRef};
use serde::Serialize;

use crate::auth::AuthContext;
use crate::body::{
    optional_boolean_field, optional_integer_field, optional_string_field, read_json_body,
    string_array_field, string_field, validation_error,
};
use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

/// `json({ issues })` (`app.ts:608`): the array under a single key, in the
/// order the store returned it.
#[derive(Serialize)]
struct IssuesBody {
    issues: Vec<Issue>,
}

/// `json({ issue })` for the single-issue responses: create (`app.ts:625`),
/// patch (`app.ts:655`), labels (`app.ts:692`), and unblock (`app.ts:744`).
#[derive(Serialize)]
struct IssueBody {
    issue: Issue,
}

/// `json({ issue, events, children })` (`app.ts:631-633`). Key order matches
/// Node's object literal, and the option fields stay explicit nulls.
#[derive(Serialize)]
struct TimelineBody {
    issue: Issue,
    events: Vec<IssueEvent>,
    children: Vec<IssueRef>,
}

/// Returns `None` when the path is not one of this module's shapes; a matched
/// branch always returns a response, including its constant 404 for a method
/// mismatch.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "issues" {
        return None;
    }
    match (ctx.key(), ctx.action()) {
        // `key === undefined` (`app.ts:597`): the collection itself.
        (None, _) => Some(collection(ctx).await),
        // `action === undefined` (`app.ts:628`): one issue's timeline. The raw
        // `:key` segment is handed over unchanged; `get_issue` canonicalizes
        // it (`TAC-0004` -> `TAC-4`) and its validation text quotes the raw
        // segment, exactly like `parseIssueKey`.
        (Some(key), None) => Some(detail(ctx, key).await),
        // `action === "labels" | "unblock"` (`app.ts:683`, `735`). Node keys
        // the branch on `segments[2]` alone and ignores any deeper segments
        // (`app.ts:723-749`), so `POST /api/issues/X/labels/y` still writes
        // X's labels; every other action keeps the dispatcher's route 404.
        (Some(key), Some(action)) => match action {
            "labels" if ctx.method() == Method::POST => Some(labels(ctx, key).await),
            "unblock" if ctx.method() == Method::POST => Some(unblock(ctx, key).await),
            _ => None,
        },
    }
}

/// `GET` and `POST /api/issues` (`app.ts:597-625`). Node checks the method
/// before it resolves auth (`app.ts:598` then `599`, `610` then `611`), so any
/// other verb is the constant route 404 without a credential.
async fn collection(ctx: &RequestContext<'_>) -> AppResult<Response> {
    match *ctx.method() {
        Method::GET => list(ctx).await,
        Method::POST => create(ctx).await,
        _ => Ok(route_not_found()),
    }
}

/// `GET /api/issues?project=&status=` (`app.ts:597-609`).
async fn list(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let store = ctx.store();
    // `queryParam` drops absent and empty values, so `?project=` and `?status=`
    // are no filter at all.
    let issues = list_issues(
        store.as_ref(),
        Some(ListIssuesOptions {
            project: ctx.query_param("project"),
            status: ctx.query_param("status"),
        }),
        Some(auth.service_actor.as_str()),
        auth.agent_name.as_deref(),
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssuesBody { issues }, &[]))
}

/// `POST /api/issues` (`app.ts:610-624`): resolve auth, then the body. The use
/// case enforces the spec human-only rule, a spec's `todo` start, and the
/// conflicting-status rejection.
async fn create(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let auth = ctx.auth().await?;

    let body = read_json_body(ctx).await?;
    let issue = create_issue(
        ctx.state().ports.as_ref(),
        CreateIssueInput {
            project: string_field(&body, "project")?,
            title: string_field(&body, "title")?,
            description: optional_string_field(&body, "description")?,
            priority: optional_integer_field(&body, "priority")?,
            status: optional_string_field(&body, "status")?,
            parent: optional_string_field(&body, "parent")?,
            // `optionalBooleanField(...)` is absent-or-false on the use case.
            spec: optional_boolean_field(&body, "spec")?.unwrap_or(false),
            actor: Some(auth.service_actor.as_str().to_owned()),
        },
    )
    .await?;

    Ok(json_response(
        StatusCode::CREATED,
        &IssueBody { issue },
        &[],
    ))
}

/// `GET` and `PATCH /api/issues/:key` (`app.ts:628-655`). Node resolves the
/// identity before it looks at the method (`app.ts:629`), so this branch
/// authenticates first and only then rejects a non-GET/PATCH method with the
/// constant route 404.
async fn detail(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    match *ctx.method() {
        Method::GET => {
            let store = ctx.store();
            let timeline = get_issue_timeline(
                store.as_ref(),
                key,
                Some(auth.service_actor.as_str()),
                auth.agent_name.as_deref(),
            )
            .await?;

            Ok(json_response(
                StatusCode::OK,
                &TimelineBody {
                    issue: timeline.issue,
                    events: timeline.events,
                    children: timeline.children,
                },
                &[],
            ))
        }
        Method::PATCH => patch(ctx, &auth, key).await,
        _ => Ok(route_not_found()),
    }
}

/// `PATCH /api/issues/:key` (`app.ts:635-654`): human only, then the body. The
/// route rejects a `project` member itself (after parsing, like Node), and the
/// use case validates the remaining fields.
async fn patch(ctx: &RequestContext<'_>, auth: &AuthContext, key: &str) -> AppResult<Response> {
    auth.require_human()?;

    let body = read_json_body(ctx).await?;
    // Node tests `body.project !== undefined`, so `null` is rejected as well.
    if body.contains_key("project") {
        return Err(validation_error("an issue's project cannot change"));
    }

    let issue = update_issue(
        ctx.state().ports.as_ref(),
        UpdateIssueInput {
            key: key.to_owned(),
            title: optional_string_field(&body, "title")?,
            description: optional_string_field(&body, "description")?,
            priority: optional_integer_field(&body, "priority")?,
            spec: optional_boolean_field(&body, "spec")?,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}

/// `POST /api/issues/:key/labels` (`app.ts:683-692`): human only, then the
/// whole `labels` array replaces the set.
async fn labels(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    auth.require_human()?;

    let body = read_json_body(ctx).await?;
    let issue = set_issue_labels(
        ctx.state().ports.as_ref(),
        SetIssueLabelsInput {
            key: key.to_owned(),
            labels: string_array_field(&body, "labels")?,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}

/// `POST /api/issues/:key/unblock` (`app.ts:735-745`): human only. Node reads
/// the body and ignores it, but a malformed body still fails before the write.
async fn unblock(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    auth.require_human()?;

    read_json_body(ctx).await?;
    let issue = unblock_issue(
        ctx.state().ports.as_ref(),
        UnblockIssueInput {
            key: key.to_owned(),
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}
