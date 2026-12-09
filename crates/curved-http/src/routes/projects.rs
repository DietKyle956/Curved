//! `/api/projects` branches: the list and detail reads plus the create, patch,
//! and delete writes.
//!
//! Node's branch order in `src/adapters/http/app.ts` gives two shapes:
//! `key === undefined` serves the collection (GET list, POST create) and
//! `action === undefined` serves the detail (GET read, PATCH update, DELETE).
//! Both resolve auth only once their shape matches; everything else in this
//! resource - including the nested `features` paths - belongs to another module
//! or keeps the constant route 404.
//!
//! The collection checks the method before resolving auth, so a non-GET/POST
//! is a route 404 without a credential. The detail resolves auth first, then
//! dispatches on the method, so an unauthenticated PATCH is a 401 and an
//! authenticated one proceeds. Writes are human only, and the body is read
//! after that check, exactly like Node.
//!
//! The list is ordered by key by the repository, excludes archived projects
//! unless `includeArchived=true` is present, and never validates the key of a
//! detail request: an unknown (or empty) key is the `not_found` service error,
//! and archived projects stay readable. Extra trailing segments fall through to
//! the features module, which owns Node's three- and four-segment `features`
//! branch and the 404 for other paths inside this resource.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::projects::{
    CreateProjectInput, DeleteProjectInput, ListProjectsOptions, UpdateProjectInput,
    create_project, delete_project, get_project, list_projects, update_project,
};
use curved_domain::ProjectWithProgress;
use serde::Serialize;

use crate::auth::AuthContext;
use crate::body::{
    nullable_integer_field, nullable_string_field, optional_boolean_field, optional_string_field,
    read_json_body, string_field, validation_error,
};
use crate::error::{empty_response, json_response, route_not_found};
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
        1 => Some(collection(ctx).await),
        2 => Some(detail(ctx).await),
        _ => None,
    }
}

/// `GET` and `POST /api/projects`. Node checks the method before resolving auth
/// on this shape (`app.ts:471-496`), so any other verb is the route 404.
async fn collection(ctx: &RequestContext<'_>) -> AppResult<Response> {
    match *ctx.method() {
        Method::GET => list(ctx).await,
        Method::POST => create(ctx).await,
        _ => Ok(route_not_found()),
    }
}

/// `GET /api/projects?includeArchived=`.
async fn list(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?;

    // `queryParam(url, "includeArchived") === "true"`: only the exact string
    // turns the archived projects on, and an empty value reads as absent.
    let include_archived = ctx.query_param("includeArchived").as_deref() == Some("true");
    let store = ctx.store();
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

/// `POST /api/projects` (`app.ts:476-490`): auth, human-only, then the body.
async fn create(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let auth = ctx.auth().await?;
    auth.require_human()?;

    let body = read_json_body(ctx).await?;
    let store = ctx.store();
    let project = create_project(
        store.as_ref(),
        CreateProjectInput {
            key: string_field(&body, "key")?,
            name: string_field(&body, "name")?,
            summary: optional_string_field(&body, "summary")?,
            description: optional_string_field(&body, "description")?,
            status: optional_string_field(&body, "status")?,
            // Absent and `null` both start empty on create.
            priority: nullable_integer_field(&body, "priority")?.flatten(),
            start_date: nullable_string_field(&body, "startDate")?.flatten(),
            target_date: nullable_string_field(&body, "targetDate")?.flatten(),
        },
    )
    .await?;
    Ok(json_response(
        StatusCode::CREATED,
        &ProjectDetailBody { project },
        &[],
    ))
}

/// `GET`, `PATCH`, and `DELETE /api/projects/:key`. Node resolves auth before
/// the method switch (`app.ts:549-594`), so an unauthenticated non-GET/PATCH/
/// DELETE is a 401 and an authenticated one is the route 404; neither is a 405.
async fn detail(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let auth = ctx.auth().await?;

    // The two-segment shape always has a key; a trailing slash yields "". The
    // use case, not the adapter, turns an unknown key into `not_found`.
    let key = ctx.key().unwrap_or("");
    match *ctx.method() {
        Method::GET => {
            let store = ctx.store();
            let project = get_project(store.as_ref(), key).await?;
            Ok(json_response(
                StatusCode::OK,
                &ProjectDetailBody { project },
                &[],
            ))
        }
        Method::PATCH => update(ctx, &auth, key).await,
        Method::DELETE => delete(ctx, &auth, key).await,
        _ => Ok(route_not_found()),
    }
}

/// `PATCH /api/projects/:key` (`app.ts:555-579`): the route rejects a `key`
/// member itself, then the use case validates at least one field, clears a
/// nullable field on `null`, and archives/restores through `archived`.
async fn update(ctx: &RequestContext<'_>, auth: &AuthContext, key: &str) -> AppResult<Response> {
    auth.require_human()?;

    let body = read_json_body(ctx).await?;
    // Node tests `body.key !== undefined`, so `null` is rejected as well.
    if body.contains_key("key") {
        return Err(validation_error("a project key cannot change"));
    }

    let project = update_project(
        ctx.state().ports.as_ref(),
        UpdateProjectInput {
            key: key.to_owned(),
            name: optional_string_field(&body, "name")?,
            summary: optional_string_field(&body, "summary")?,
            description: optional_string_field(&body, "description")?,
            status: optional_string_field(&body, "status")?,
            priority: nullable_integer_field(&body, "priority")?,
            start_date: nullable_string_field(&body, "startDate")?,
            target_date: nullable_string_field(&body, "targetDate")?,
            archived: optional_boolean_field(&body, "archived")?,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;
    Ok(json_response(
        StatusCode::OK,
        &ProjectDetailBody { project },
        &[],
    ))
}

/// `DELETE /api/projects/:key` (`app.ts:580-593`): the confirmation is a
/// required string, and a mismatch is rejected by the use case before the
/// existence check. Success has no body and no content type.
async fn delete(ctx: &RequestContext<'_>, auth: &AuthContext, key: &str) -> AppResult<Response> {
    auth.require_human()?;

    let body = read_json_body(ctx).await?;
    let confirm_key = string_field(&body, "confirmKey")?;

    delete_project(
        ctx.state().ports.as_ref(),
        DeleteProjectInput {
            key: key.to_owned(),
            confirm_key,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;
    Ok(empty_response(StatusCode::NO_CONTENT, &[]))
}
