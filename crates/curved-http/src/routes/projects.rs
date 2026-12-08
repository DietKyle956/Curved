//! `/api/projects` read branches: the list and the single-project read.
//!
//! Node's branch order in `src/adapters/http/app.ts` gives two read shapes:
//! `key === undefined` serves the authenticated list, and `action === undefined`
//! serves the detail read (`GET /:key`). Both resolve auth only once their
//! shape matches; everything else in this resource - including the nested
//! `features` paths and the write verbs - belongs to another module or keeps
//! the constant route 404.
//!
//! The list is ordered by key by the repository, excludes archived projects
//! unless `includeArchived=true` is present, and never validates the key of a
//! detail request: an unknown (or empty) key is the `not_found` service error,
//! and archived projects stay readable. Extra trailing segments fall through to
//! the features module, which owns Node's three-segment `features` branch and
//! the 404 for other three-segment paths inside this resource.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::projects::{ListProjectsOptions, get_project, list_projects};
use curved_domain::ProjectWithProgress;
use serde::Serialize;

use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

#[derive(Serialize)]
struct ProjectListBody {
    projects: Vec<ProjectWithProgress>,
}

#[derive(Serialize)]
struct ProjectDetailBody {
    project: ProjectWithProgress,
}

/// Returns `None` when the path is not one of this module's shapes; a matched
/// branch returns its response, including the constant 404 for a wrong method.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "projects" {
        return None;
    }
    match ctx.segment_count() {
        1 => Some(list(ctx).await),
        2 => Some(detail(ctx).await),
        _ => None,
    }
}

/// `GET /api/projects`. Node checks the method before resolving auth, so a
/// non-GET is the plain route 404 rather than a 401; `POST` is the write slice.
async fn list(ctx: &RequestContext<'_>) -> AppResult<Response> {
    if ctx.method() != Method::GET {
        return Ok(route_not_found());
    }
    ctx.auth().await?;

    // `queryParam(url, "includeArchived") === "true"`: only the exact string
    // turns the archived projects on, and an empty value reads as absent.
    let include_archived = ctx.query_param("includeArchived").as_deref() == Some("true");
    let store = ctx.state().ports.reader();
    let projects = list_projects(
        store.as_ref(),
        Some(ListProjectsOptions { include_archived }),
    )
    .await?;
    Ok(json_response(
        StatusCode::OK,
        &ProjectListBody { projects },
        &[],
    ))
}

/// `GET /api/projects/:key`. Node resolves auth before the method switch in
/// the `action === undefined` branch, so an unauthenticated non-GET on this
/// shape is a 401 and an authenticated one is the route 404; neither is a 405.
async fn detail(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?;
    if ctx.method() != Method::GET {
        return Ok(route_not_found());
    }

    // The two-segment shape always has a key; a trailing slash yields "". The
    // use case, not the adapter, turns an unknown key into `not_found`.
    let key = ctx.key().unwrap_or("");
    let store = ctx.state().ports.reader();
    let project = get_project(store.as_ref(), key).await?;
    Ok(json_response(
        StatusCode::OK,
        &ProjectDetailBody { project },
        &[],
    ))
}
