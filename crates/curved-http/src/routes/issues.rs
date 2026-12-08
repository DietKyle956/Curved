//! The `/api/issues` read branches: the filtered issue list and one issue's
//! timeline.
//!
//! Ported from `handleApi` (`src/adapters/http/app.ts:596-655`). The branch is
//! entered on the resource alone. Exactly one segment is the list
//! (`app.ts:597-625`); two segments with no action are the timeline
//! (`app.ts:628-655`). Every path with a third segment is one of Node's issue
//! write routes (`transition`, `comments`, `labels`, `relations`, `block`,
//! `unblock`, `release`), so the module declines it and lets the dispatcher
//! keep the constant route 404 until that slice lands.
//!
//! Both reads pass the reading actor through `issueContext`: the service actor
//! string plus the agent name when one is authenticated, never a synthesized
//! one. The use cases rebuild `allowedTransitions` per viewer, order the list
//! by project key then number, order events by id, children by number, labels
//! by name, and sort relations.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::issues::{ListIssuesOptions, get_issue_timeline, list_issues};
use curved_domain::{Issue, IssueEvent, IssueRef};
use serde::Serialize;

use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

/// `json({ issues })` (`app.ts:608`): the array under a single key, in the
/// order the store returned it.
#[derive(Serialize)]
struct IssuesBody {
    issues: Vec<Issue>,
}

/// `json({ issue, events, children })` (`app.ts:631-633`). Key order matches
/// Node's object literal, and the option fields stay explicit nulls.
#[derive(Serialize)]
struct TimelineBody {
    issue: Issue,
    events: Vec<IssueEvent>,
    children: Vec<IssueRef>,
}

/// Returns `None` when the path is not a two-or-fewer-segment issue read; a
/// matched branch always returns a response, including its constant 404 for a
/// method mismatch.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "issues" {
        return None;
    }
    match (ctx.key(), ctx.action()) {
        // `key === undefined` (`app.ts:597`): the collection itself.
        (None, _) => Some(list(ctx).await),
        // `action === undefined` (`app.ts:628`): one issue's timeline. The raw
        // `:key` segment is handed over unchanged; `get_issue` canonicalizes
        // it (`TAC-0004` -> `TAC-4`) and its validation text quotes the raw
        // segment, exactly like `parseIssueKey`.
        (Some(key), None) => Some(detail(ctx, key).await),
        // Three or more segments: Node's issue write routes. Not this module.
        (Some(_), Some(_)) => None,
    }
}

/// `GET /api/issues?project=&status=` (`app.ts:597-609`). Node checks the
/// method before it resolves auth (`app.ts:598` then `599`), so an
/// unauthenticated `POST /api/issues` is the constant route 404, not a 401.
/// `POST` is a write route owned by another slice.
async fn list(ctx: &RequestContext<'_>) -> AppResult<Response> {
    if ctx.method() != Method::GET {
        return Ok(route_not_found());
    }

    let auth = ctx.auth().await?;
    let store = ctx.state().ports.reader();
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

/// `GET /api/issues/:key` (`app.ts:628-655`). Node resolves the identity
/// before it looks at the method (`app.ts:629`), so this branch authenticates
/// first and only then rejects a non-GET method with the constant route 404.
/// `PATCH` is a write route owned by another slice.
async fn detail(ctx: &RequestContext<'_>, key: &str) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    if ctx.method() != Method::GET {
        return Ok(route_not_found());
    }

    let store = ctx.state().ports.reader();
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
