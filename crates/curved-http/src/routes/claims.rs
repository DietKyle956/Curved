//! `POST /api/claims/next`: claim the highest-priority ready issue for an
//! agent.
//!
//! From `handleApi` (`app.ts:770-779`). The shape is checked before auth: a
//! key other than `next`, any action segment, or a non-POST method is the
//! constant route 404 without a credential. Only then does the branch resolve
//! an agent identity, read and discard the body, and pass the optional
//! `?project=` filter to the queue use case. A successful claim is `201
//! {issue}`; an agent busy in that project is `409 agent_busy`, and an empty
//! queue is `409 no_ready_issue`.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::queue::{ClaimNextOptions, claim_next};
use curved_domain::Issue;
use serde::Serialize;

use crate::body::read_json_body;
use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

/// `json({ issue }, 201)` (`app.ts:779`).
#[derive(Serialize)]
struct IssueBody {
    issue: Issue,
}

/// Returns `None` when the request is not this route at all; every `claims`
/// path is matched here, including the constant 404 for a shape or method
/// mismatch.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "claims" {
        return None;
    }
    // app.ts:771: `key !== "next" || action !== undefined || method !==
    // "POST"`. `key` is `segments[1]`, so `/api/claims`, a trailing slash, and
    // any deeper path are the constant route 404 before authentication.
    if ctx.key() != Some("next") || ctx.action().is_some() || ctx.method() != Method::POST {
        return Some(Ok(route_not_found()));
    }
    Some(next(ctx).await)
}

/// Resolves the agent, discards the body, then claims with the same `project`
/// option Node passes (`app.ts:775-777`).
async fn next(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    let agent = auth.require_agent()?;
    read_json_body(ctx).await?;
    let issue = claim_next(
        ctx.state().ports.as_ref(),
        &ClaimNextOptions {
            project: ctx.query_param("project"),
        },
        &agent,
    )
    .await?;

    Ok(json_response(
        StatusCode::CREATED,
        &IssueBody { issue },
        &[],
    ))
}
