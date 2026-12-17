//! The `/api/issues` branches: the filtered issue list, one issue's timeline,
//! and the issue writes this adapter owns (create, patch, label replacement,
//! unblock, transition, comments, relations, block, release).
//!
//! Ported from `handleApi` (`src/adapters/http/app.ts:596-755`). The branch is
//! entered on the resource alone. Exactly one segment is the collection
//! (`app.ts:597-625`): GET lists and POST creates. Two segments with no action
//! are the detail (`app.ts:628-655`): GET reads the timeline and PATCH edits.
//! Three or more segments whose action is `transition`, `comments`, `labels`,
//! `relations`, `block`, `unblock`, or `release` are the remaining writes
//! (`app.ts:657-755`); Node keys those branches on the action segment and
//! ignores any deeper segments, except the relation delete which additionally
//! requires exactly one blocked segment (`app.ts:696-722`). Every other three-
//! or more-segment path keeps the dispatcher's constant route 404.
//!
//! Node's auth ordering is preserved exactly. The collection checks the method
//! before it resolves auth, so a non-GET/POST is the constant route 404
//! without a credential. The detail resolves auth before its method switch, so
//! an unauthenticated PATCH is a 401 and an authenticated one proceeds. The
//! action branches resolve auth only inside a matched method. Human-only
//! writes call `require_human` before they read the body; agent-only writes
//! call `require_agent` before they read it, then discard or parse it as Node
//! does. The relation delete percent-decodes only its fourth segment, like
//! `decodeURIComponent`, and a malformed escape becomes the internal 500.
//!
//! Reads pass the reading actor through `issueContext`: the service actor
//! string plus the agent name when one is authenticated, never a synthesized
//! one. The use cases rebuild `allowedTransitions` per viewer, order the list
//! by project key then number, order events by id, children by number, labels
//! by name, and sort relations.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::use_cases::blocking::{
    BlockIssueInput, UnblockIssueInput, block_issue, unblock_issue,
};
use curved_application::use_cases::comments::{CommentInput, comment_on_issue};
use curved_application::use_cases::issues::{
    CreateIssueInput, ListIssuesOptions, MoveIssueInput, UpdateIssueInput, create_issue,
    get_issue_timeline, list_issues, move_issue, update_issue,
};
use curved_application::use_cases::labels::{SetIssueLabelsInput, set_issue_labels};
use curved_application::use_cases::queue::{
    ReleaseClaimInput, SubmitForReviewInput, release_claim, submit_for_review,
};
use curved_application::use_cases::relations::{
    AddRelationInput, RemoveRelationInput, add_relation, remove_relation,
};
use curved_application::{AppError, AppResult};
use curved_domain::{Issue, IssueEvent, IssueRef};
use serde::Serialize;

use crate::auth::AuthContext;
use crate::body::{
    nullable_integer_field, nullable_string_field, optional_boolean_field, optional_integer_field,
    optional_string_field, read_json_body, string_array_field, string_field, validation_error,
};
use crate::error::{json_response, route_not_found};
use crate::routes::{RequestContext, decode_uri_component};

/// `json({ issues })` (`app.ts:608`): the array under a single key, in the
/// order the store returned it.
#[derive(Serialize)]
struct IssuesBody {
    issues: Vec<Issue>,
}

/// `json({ issue })` for the single-issue responses: create (`app.ts:625`),
/// patch (`app.ts:655`), every action write, and unblock (`app.ts:744`).
#[derive(Serialize)]
struct IssueBody {
    issue: Issue,
}

/// `json({ event }, 201)` for a new comment (`app.ts:680`).
#[derive(Serialize)]
struct EventBody {
    event: IssueEvent,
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
        // `action` is one of Node's issue writes (`app.ts:657-755`). Node keys
        // the branch on `segments[2]` and ignores deeper segments except the
        // relation delete, which also requires a fourth segment and forbids a
        // fifth (`app.ts:696-704`). Every other action keeps the dispatcher's
        // route 404.
        (Some(key), Some(action)) => match action {
            "transition" if ctx.method() == Method::POST => Some(transition(ctx, key).await),
            "review" if ctx.method() == Method::POST => Some(review(ctx, key).await),
            "comments" if ctx.method() == Method::POST => Some(comments(ctx, key).await),
            "labels" if ctx.method() == Method::POST => Some(labels(ctx, key).await),
            "relations" if ctx.method() == Method::POST => Some(add_relation_route(ctx, key).await),
            "relations"
                if ctx.method() == Method::DELETE
                    && ctx.segment(3).is_some()
                    && ctx.segment(4).is_none() =>
            {
                Some(remove_relation_route(ctx, key).await)
            }
            "block" if ctx.method() == Method::POST => Some(block(ctx, key).await),
            "unblock" if ctx.method() == Method::POST => Some(unblock(ctx, key).await),
            "release" if ctx.method() == Method::POST => Some(release(ctx, key).await),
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

/// `GET /api/issues?project=&status=&feature=` (`app.ts:597-609`). The
/// feature filter is the raw query string; the use case requires a project
/// alongside it and resolves the number inside that project.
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
            feature: ctx.query_param("feature"),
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
            feature: optional_integer_field(&body, "feature")?,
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
            feature: nullable_integer_field(&body, "feature")?,
            parent: nullable_string_field(&body, "parent")?,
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

/// `POST /api/issues/:key/transition` (`app.ts:657-669`): resolve auth, then
/// the body. Unlike the move CLI there is no human-only gate: the use case
/// derives the actor's legal edges, moves the claim, and rejects a spec move by
/// a non-human itself. The response is the issue re-projected through the
/// acting context, so `allowedTransitions` is the new state's actor-relative
/// set.
async fn transition(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let body = read_json_body(ctx).await?;
    let issue = move_issue(
        ctx.state().ports.as_ref(),
        MoveIssueInput {
            key: key.to_owned(),
            to: string_field(&body, "to")?,
            body: optional_string_field(&body, "body")?,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}

/// `POST /api/issues/:key/review`: the agent-only review submission use case,
/// which retains the claim and appends a `review_submitted` event carrying the
/// summary. This is separate from the generic transition route because the
/// ownership checks and event kind differ.
async fn review(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let agent = auth.require_agent()?;
    let body = read_json_body(ctx).await?;
    let issue = submit_for_review(
        ctx.state().ports.as_ref(),
        SubmitForReviewInput {
            key: key.to_owned(),
            agent,
            summary: string_field(&body, "summary")?,
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}

/// `POST /api/issues/:key/comments` (`app.ts:671-681`): resolve auth, then the
/// body. The use case trims the text, validates it, enforces agent ownership
/// of a claimed issue, and records one `comment` event.
async fn comments(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let body = read_json_body(ctx).await?;
    let event = comment_on_issue(
        ctx.state().ports.as_ref(),
        CommentInput {
            key: key.to_owned(),
            body: string_field(&body, "body")?,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(
        StatusCode::CREATED,
        &EventBody { event },
        &[],
    ))
}

/// `POST /api/issues/:key/relations` (`app.ts:698-710`): resolve auth, then the
/// body. `:key` is the blocked issue and the JSON `blocking` field names the
/// blocker; the response is the blocked issue with its sorted relation sets.
async fn add_relation_route(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let body = read_json_body(ctx).await?;
    let issue = add_relation(
        ctx.state().ports.as_ref(),
        AddRelationInput {
            blocked: key.to_owned(),
            blocking: string_field(&body, "blocking")?,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}

/// `DELETE /api/issues/:key/relations/:blocked` (`app.ts:712-722`): resolve
/// auth, then percent-decode the blocked segment only. Node's
/// `decodeURIComponent` throws on a malformed escape, which the outer handler
/// renders as the fixed internal 500. The relation delete reads no body.
async fn remove_relation_route(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    // The DELETE dispatch arm only reaches this function when segment 3
    // (the blocked key) is present and segment 4 is absent.
    let raw = ctx
        .segment(3)
        .expect("DELETE relation dispatch requires the blocked segment");
    let blocking = decode_uri_component(raw).ok_or_else(|| {
        AppError::internal(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "URI malformed",
        ))
    })?;
    let issue = remove_relation(
        ctx.state().ports.as_ref(),
        RemoveRelationInput {
            blocked: key.to_owned(),
            blocking,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}

/// `POST /api/issues/:key/block` (`app.ts:724-733`): the agent gate runs before
/// the body is read, exactly like Node's `requireAgent(await auth())` then
/// `requestBody()`. The use case releases the claim, returns the issue to todo,
/// and records the trimmed reason.
async fn block(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let agent = auth.require_agent()?;
    let body = read_json_body(ctx).await?;
    let issue = block_issue(
        ctx.state().ports.as_ref(),
        BlockIssueInput {
            key: key.to_owned(),
            agent,
            reason: string_field(&body, "reason")?,
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &IssueBody { issue }, &[]))
}

/// `POST /api/issues/:key/release` (`app.ts:747-755`): the agent gate runs
/// before the body is read and discarded, matching Node's
/// `requireAgent(await auth())` then `await requestBody()`.
async fn release(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let agent = auth.require_agent()?;
    read_json_body(ctx).await?;
    let issue = release_claim(
        ctx.state().ports.as_ref(),
        ReleaseClaimInput {
            key: key.to_owned(),
            agent,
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
