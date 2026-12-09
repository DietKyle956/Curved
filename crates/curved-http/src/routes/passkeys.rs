//! Passkey routes: public availability, human listing and registration, human
//! deletion, and the two unauthenticated sign-in branches, ported from the
//! `passkeys` and `session/passkey` branches of `handleApi`.
//!
//! Authentication is lazy inside each branch, so an unknown path or method is
//! the constant 404 rather than a 401. `POST /api/session/passkey/options` is
//! the one route in this module that is reached through [`handle_session`],
//! because the session module owns the outer `session` segment.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppError;
use curved_application::AppResult;
use curved_application::use_cases::passkeys::{
    FinishPasskeyLoginInput, FinishPasskeyRegistrationInput, delete_passkey, finish_passkey_login,
    finish_passkey_registration, list_passkeys, passkeys_available, start_passkey_login,
    start_passkey_registration,
};
use curved_domain::PasskeySummary;
use serde::Serialize;
use serde_json::Value;

use crate::auth::serialize_session_cookie;
use crate::body::{object_field, optional_string_field, read_json_body, string_field};
use crate::error::{empty_response, json_response, route_not_found};
use crate::routes::{RequestContext, decode_uri_component};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AvailableBody {
    available: bool,
    other_domain: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChallengeBody {
    challenge_id: String,
    options: Value,
}

#[derive(Serialize)]
struct PasskeysBody {
    passkeys: Vec<PasskeySummary>,
}

#[derive(Serialize)]
struct PasskeyBody {
    passkey: PasskeySummary,
}

#[derive(Serialize)]
struct SessionBody {
    actor: ActorBody,
}

#[derive(Serialize)]
struct ActorBody {
    #[serde(rename = "type")]
    kind: &'static str,
    name: Option<String>,
}

pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "passkeys" {
        return None;
    }
    Some(handle_passkeys(ctx).await)
}

/// The `session/passkey` branch, called by the session module after it matches
/// the `session` resource. Any other path is not ours.
pub async fn handle_session(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "session" || ctx.key() != Some("passkey") {
        return None;
    }
    Some(session_passkey(ctx).await)
}

async fn handle_passkeys(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let Some(key) = ctx.key() else {
        if ctx.method() == Method::GET {
            return list_human(ctx).await;
        }
        if ctx.method() == Method::POST {
            return register(ctx).await;
        }
        return Ok(route_not_found());
    };
    if key == "available" {
        if ctx.action().is_some() || ctx.method() != Method::GET {
            return Ok(route_not_found());
        }
        return available(ctx).await;
    }
    if key == "options" {
        if ctx.action().is_some() || ctx.method() != Method::POST {
            return Ok(route_not_found());
        }
        return start_registration(ctx).await;
    }
    if ctx.action().is_none() && ctx.method() == Method::DELETE {
        return delete(ctx).await;
    }
    Ok(route_not_found())
}

/// Public on purpose: the sign-in page asks whether this domain has a usable
/// credential before any authentication. The response is never cached.
async fn available(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let store = ctx.store();
    let availability = passkeys_available(store.as_ref(), &ctx.webauthn().rp_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &AvailableBody {
            available: availability.available,
            other_domain: availability.other_domain,
        },
        &[("cache-control", "no-store")],
    ))
}

async fn list_human(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?.require_human()?;
    let store = ctx.store();
    let passkeys = list_passkeys(store.as_ref(), &ctx.webauthn().rp_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &PasskeysBody { passkeys },
        &[],
    ))
}

async fn start_registration(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?.require_human()?;
    let started = start_passkey_registration(ctx.state().ports.as_ref(), ctx.webauthn()).await?;
    Ok(json_response(
        StatusCode::OK,
        &ChallengeBody {
            challenge_id: started.challenge_id,
            options: started.options,
        },
        &[],
    ))
}

async fn register(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?.require_human()?;
    let body = read_json_body(ctx).await?;
    let challenge_id = string_field(&body, "challengeId")?;
    let nickname =
        optional_string_field(&body, "nickname")?.unwrap_or_else(|| "Passkey".to_owned());
    let response = Value::Object(object_field(&body, "response")?.clone());
    let passkey = finish_passkey_registration(
        ctx.state().ports.as_ref(),
        ctx.webauthn(),
        FinishPasskeyRegistrationInput {
            challenge_id,
            nickname,
            response,
        },
    )
    .await?;
    Ok(json_response(
        StatusCode::CREATED,
        &PasskeyBody { passkey },
        &[],
    ))
}

async fn delete(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?.require_human()?;
    let raw = ctx
        .key()
        .expect("the delete branch is only entered with a key segment");
    // Node's `decodeURIComponent` throws a `URIError` on a malformed escape,
    // which the outer handler renders as the fixed internal 500.
    let id = decode_uri_component(raw)
        .ok_or_else(|| AppError::internal(std::io::Error::other("malformed passkey id")))?;
    delete_passkey(ctx.store().as_ref(), &id).await?;
    Ok(empty_response(StatusCode::NO_CONTENT, &[]))
}

async fn session_passkey(ctx: &RequestContext<'_>) -> AppResult<Response> {
    if ctx.action() == Some("options") {
        if ctx.method() != Method::POST {
            return Ok(route_not_found());
        }
        // Sign-in is asked for before any credential exists in a browser
        // session; it is intentionally unauthenticated. Trailing segments
        // after `options` are ignored, exactly like the Node branch.
        let started = start_passkey_login(ctx.state().ports.as_ref(), ctx.webauthn()).await?;
        return Ok(json_response(
            StatusCode::OK,
            &ChallengeBody {
                challenge_id: started.challenge_id,
                options: started.options,
            },
            &[],
        ));
    }
    if ctx.action().is_none() && ctx.method() == Method::POST {
        let body = read_json_body(ctx).await?;
        let challenge_id = string_field(&body, "challengeId")?;
        let response = Value::Object(object_field(&body, "response")?.clone());
        let session = finish_passkey_login(
            ctx.state().ports.as_ref(),
            ctx.webauthn(),
            FinishPasskeyLoginInput {
                challenge_id,
                response,
            },
        )
        .await?;
        let cookie = serialize_session_cookie(&session.cookie_value, ctx.cookie_secure());
        return Ok(json_response(
            StatusCode::OK,
            &SessionBody {
                actor: ActorBody {
                    kind: "human",
                    name: None,
                },
            },
            &[("set-cookie", cookie.as_str())],
        ));
    }
    Ok(route_not_found())
}
