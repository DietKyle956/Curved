//! `GET /api/projects/:key/features`: one project's numbered feature list.
//!
//! Node nests this branch inside `projects` (`src/adapters/http/app.ts:499`):
//! `action === "features"` with exactly three segments. Authentication is
//! resolved only after the shape matches, so an unmatched path keeps the
//! constant 404 rather than turning into a 401.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::features::{ListFeaturesInput, list_features};
use curved_domain::Feature;
use serde::Serialize;

use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

#[derive(Serialize)]
struct FeaturesBody {
    features: Vec<Feature>,
}

/// Returns `None` unless the path is exactly `/api/projects/:key/features`.
/// The listing branch is GET only; every other method on the same shape keeps
/// Node's constant route 404.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "projects" || ctx.action() != Some("features") {
        return None;
    }
    if ctx.segment_count() != 3 {
        return None;
    }
    if ctx.method() != Method::GET {
        return Some(Ok(route_not_found()));
    }

    Some(list(ctx).await)
}

/// Mirrors `app.ts:501-507`: resolve the request identity, then list with the
/// raw `:key` segment and the `status` query value. The use case validates the
/// key and the status before it looks the project up, so an invalid status on
/// an unknown project is a 400, not a 404.
async fn list(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?;

    let store = ctx.state().ports.reader();
    let features = list_features(
        store.as_ref(),
        ListFeaturesInput {
            project: ctx.key().unwrap_or_default().to_owned(),
            status: ctx.query_param("status"),
        },
    )
    .await?;

    Ok(json_response(
        StatusCode::OK,
        &FeaturesBody { features },
        &[],
    ))
}
