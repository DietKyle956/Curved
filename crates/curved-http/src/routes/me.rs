//! `GET /api/me`: the authenticated actor, and nothing else.
//!
//! Node resolves auth lazily only after confirming the path and method, so an
//! unmatched `/api/me` request is a 404 even without credentials.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use serde::Serialize;

use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

#[derive(Serialize)]
struct MeBody {
    actor: ActorBody,
}

#[derive(Serialize)]
struct ActorBody {
    #[serde(rename = "type")]
    kind: &'static str,
    name: Option<String>,
}

/// Returns `None` when the request is not this route at all; a matched branch
/// returns the response, including its constant 404 for key/method mismatches.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "me" {
        return None;
    }
    if ctx.key().is_some() || ctx.method() != Method::GET {
        return Some(Ok(route_not_found()));
    }

    let auth = match ctx.auth().await {
        Ok(auth) => auth,
        Err(error) => return Some(Err(error)),
    };
    let body = MeBody {
        actor: ActorBody {
            kind: auth.actor.type_name(),
            name: auth.actor.name.clone(),
        },
    };
    Some(Ok(json_response(StatusCode::OK, &body, &[])))
}
