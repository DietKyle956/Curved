//! `GET /api/ready`: the ready backlog plus the reading agent's active claims.
//!
//! From `handleApi` (app.ts:757-768). The branch is matched on the resource
//! alone; any further segment or a non-GET method is the constant route 404
//! before authentication. Once committed, any authenticated actor may read the
//! queue, and the use case derives per-viewer `allowedTransitions` and leaves
//! `busy` empty for humans.
//!
//! The body is the raw `{ready, busy}` envelope - Node returns `json(queue)`
//! with no extra wrapper - and `?project=` is passed through as the queue
//! filter, with an absent or empty value meaning every project.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::queue::{ListReadyOptions, list_ready};
use curved_domain::Issue;
use serde::Serialize;

use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

#[derive(Serialize)]
struct ReadyBody {
    ready: Vec<Issue>,
    busy: Vec<String>,
}

/// Returns `None` when the request is not this route at all; a matched branch
/// returns the response, including its constant 404 for key/method mismatches.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "ready" {
        return None;
    }
    // app.ts:758: `key !== undefined || method !== "GET"`. `key` is
    // `segments[1]`, so even a trailing slash (`""`) lands here.
    if ctx.key().is_some() || ctx.method() != Method::GET {
        return Some(Ok(route_not_found()));
    }
    Some(ready(ctx).await)
}

/// Resolves the actor only after the shape matched, then reads the queue with
/// the same `project` option and `issueContext` Node passes (app.ts:760-766).
async fn ready(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let state = ctx.state();
    let store = state.ports.reader();
    let queue = list_ready(
        store.as_ref(),
        &ListReadyOptions {
            project: ctx.query_param("project"),
        },
        Some(auth.service_actor.as_str()),
        auth.agent_name.as_deref(),
    )
    .await?;
    Ok(json_response(
        StatusCode::OK,
        &ReadyBody {
            ready: queue.ready,
            busy: queue.busy,
        },
        &[],
    ))
}
