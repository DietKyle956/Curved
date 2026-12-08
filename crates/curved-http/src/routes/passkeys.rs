//! Passkey routes. B1 implements `GET /api/passkeys/available`; the
//! authenticated listing, registration, and deletion branches stay unhandled
//! until their slice lands, so they keep the constant route 404.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::use_cases::passkeys::passkeys_available;
use serde::Serialize;

use crate::error::{json_response, route_not_found};
use crate::routes::RequestContext;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AvailableBody {
    available: bool,
    other_domain: i64,
}

pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "passkeys" {
        return None;
    }
    if ctx.key() == Some("available") {
        if ctx.action().is_some() || ctx.method() != Method::GET {
            return Some(Ok(route_not_found()));
        }
        return Some(available(ctx).await);
    }
    None
}

/// Public on purpose: the sign-in page asks whether this domain has a usable
/// credential before any authentication. The response is never cached.
async fn available(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let state = ctx.state();
    let store = state.ports.reader();
    let availability = passkeys_available(store.as_ref(), &state.rp_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &AvailableBody {
            available: availability.available,
            other_domain: availability.other_domain,
        },
        &[("cache-control", "no-store")],
    ))
}
