//! `/api/projects/:key/features`: one project's numbered feature list plus the
//! create and move writes.
//!
//! Node nests these branches inside `projects` (`src/adapters/http/app.ts:499`):
//! `action === "features"` with exactly three segments is the collection (GET
//! list, POST create), and exactly four segments is the per-number detail,
//! where only PATCH with a positive decimal number is a move. Everything else
//! in this branch is the constant route 404 before auth. Authentication is
//! resolved only after the shape matches, so an unmatched path keeps the
//! constant 404 rather than turning into a 401.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::use_cases::features::{
    CreateFeatureInput, ListFeaturesInput, MoveFeatureInput, create_feature, list_features,
    move_feature,
};
use curved_application::{AppError, AppResult};
use curved_domain::Feature;
use serde::Serialize;

use crate::body::{optional_string_field, read_json_body, string_field, validation_error};
use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

#[derive(Serialize)]
struct FeaturesBody {
    features: Vec<Feature>,
}

#[derive(Serialize)]
struct FeatureBody {
    feature: Feature,
}

/// Returns `None` unless the path is `/api/projects/:key/features` or its
/// single-number detail child. A matched branch always returns a response,
/// including its constant 404 for a method or number mismatch.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "projects" || ctx.action() != Some("features") {
        return None;
    }
    match ctx.segment_count() {
        3 => Some(collection(ctx).await),
        4 => Some(move_one(ctx).await),
        _ => Some(Ok(route_not_found())),
    }
}

/// `GET` and `POST /api/projects/:key/features` (`app.ts:500-520`).
async fn collection(ctx: &RequestContext<'_>) -> AppResult<Response> {
    match *ctx.method() {
        Method::GET => list(ctx).await,
        Method::POST => create(ctx).await,
        _ => Ok(route_not_found()),
    }
}

/// Mirrors `app.ts:501-507`: resolve the request identity, then list with the
/// raw `:key` segment and the `status` query value. The use case validates the
/// key and the status before it looks the project up, so an invalid status on
/// an unknown project is a 400, not a 404.
async fn list(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?;

    let store = ctx.store();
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

/// `POST /api/projects/:key/features` (`app.ts:508-519`): humans and agents
/// may both plan a feature; the number and starting status come from the use
/// case, so a second project's features start at F1 independently.
async fn create(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let auth = ctx.auth().await?;

    let body = read_json_body(ctx).await?;
    let feature = create_feature(
        ctx.state().ports.as_ref(),
        CreateFeatureInput {
            project: ctx.key().unwrap_or_default().to_owned(),
            title: string_field(&body, "title")?,
            description: optional_string_field(&body, "description")?,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(
        StatusCode::CREATED,
        &FeatureBody { feature },
        &[],
    ))
}

/// `PATCH /api/projects/:key/features/:number` (`app.ts:522-544`). The route
/// shape is checked before auth: exactly four segments, `/^\d+$/`, and a value
/// greater than zero. The move itself is human only, and the body is read only
/// after that check.
async fn move_one(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let Some(raw_number) = ctx.segment(3) else {
        return Ok(route_not_found());
    };
    let Some(segment_number) = positive_number(raw_number) else {
        return Ok(route_not_found());
    };
    if ctx.method() != Method::PATCH {
        return Ok(route_not_found());
    }

    let auth = ctx.auth().await?;
    auth.require_human()?;

    let body = read_json_body(ctx).await?;
    let status = string_field(&body, "status")?;
    // Node oracle: `Number(segment)` reaches `validateFeatureNumber`
    // (`src/domain/validation.ts:311-318`), whose message interpolates the
    // JavaScript number string. A safe integer above the int4 column still
    // passes that check, so its bind overflow surfaces as the internal 500
    // (`src/adapters/http/app.ts:522-543`).
    if !segment_number.is_finite() || segment_number > MAX_SAFE_INTEGER {
        return Err(validation_error(format!(
            "feature number must be a positive integer, got \"{}\"",
            js_number_string(segment_number)
        )));
    }
    if segment_number > i32::MAX as f64 {
        return Err(AppError::internal(
            "feature number exceeds the int4 feature-number column",
        ));
    }
    let number = segment_number as i32;

    let feature = move_feature(
        ctx.state().ports.as_ref(),
        MoveFeatureInput {
            project: ctx.key().unwrap_or_default().to_owned(),
            number,
            status,
            actor: Some(auth.service_actor.as_str().to_owned()),
            agent: auth.agent_name.clone(),
        },
    )
    .await?;

    Ok(json_response(StatusCode::OK, &FeatureBody { feature }, &[]))
}

/// Node's `/^\d+$/.test(segment)` and `Number(segment) > 0` gate. `f64` parsing
/// is JavaScript's `Number` for a digit string, including `Infinity` when the
/// magnitude overflows.
fn positive_number(segment: &str) -> Option<f64> {
    if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value = segment.parse::<f64>().ok()?;
    (value > 0.0).then_some(value)
}

/// `Number.MAX_SAFE_INTEGER`, the largest integer JavaScript's
/// `Number.isSafeInteger` accepts.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// JavaScript switches `String(number)` to exponent form at 1e21.
const JS_EXPONENT_THRESHOLD: f64 = 1e21;

/// JavaScript's `String(value)` for the positive number a digit segment parses
/// to. Rust's `Display` already emits the shortest round-trip decimal below
/// the exponent threshold; above it JavaScript uses a signed exponent.
fn js_number_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == f64::INFINITY {
        return "Infinity".to_owned();
    }
    if value == f64::NEG_INFINITY {
        return "-Infinity".to_owned();
    }
    if value < JS_EXPONENT_THRESHOLD {
        return value.to_string();
    }
    let exponential = format!("{value:e}");
    match exponential.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => exponential,
    }
}
