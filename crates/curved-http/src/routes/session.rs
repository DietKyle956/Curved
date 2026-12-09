//! `POST /api/session` and `DELETE /api/session`: browser session login and
//! logout, ported from the `session` branch of `handleApi`.
//!
//! A `key` segment is the constant 404 before any auth, except
//! `session/passkey`, which is delegated to the passkey module. Login reads and
//! validates the JSON body before comparing the token, so a bad body is a 400
//! even without credentials. Logout authenticates first.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::ports::SessionMethod;
use curved_application::use_cases::sessions::{CreateSessionInput, create_session, delete_session};
use curved_crypto::constant_time_equal;
use curved_domain::{ErrorCode, ServiceError};
use serde::Serialize;

use crate::auth::{serialize_cleared_session_cookie, serialize_session_cookie};
use crate::body::{optional_string_field, read_json_body};
use crate::error::{empty_response, json_response, route_not_found};
use crate::routes::RequestContext;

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
    if ctx.resource() != "session" {
        return None;
    }
    let Some(key) = ctx.key() else {
        let result = if ctx.method() == Method::POST {
            login(ctx).await
        } else if ctx.method() == Method::DELETE {
            logout(ctx).await
        } else {
            Ok(route_not_found())
        };
        return Some(result);
    };
    if key == "passkey" {
        return crate::routes::passkeys::handle_session(ctx).await;
    }
    Some(Ok(route_not_found()))
}

/// Logs the operator in with the UI token from the body. Authorization is
/// never consulted here: login itself establishes the credential.
async fn login(ctx: &RequestContext<'_>) -> AppResult<Response> {
    let body = read_json_body(ctx).await?;
    let token = optional_string_field(&body, "token")?;
    let valid = token.is_some_and(|token| constant_time_equal(&token, ctx.ui_token()));
    if !valid {
        return Err(ServiceError::new(ErrorCode::NotAuthenticated, "token is not valid").into());
    }

    let store = ctx.store();
    let session = create_session(
        store.as_ref(),
        CreateSessionInput {
            method: SessionMethod::Token,
            credential_id: None,
        },
    )
    .await?;
    let cookie = serialize_session_cookie(&session.cookie_value, ctx.cookie_secure());
    Ok(json_response(
        StatusCode::OK,
        &SessionBody {
            actor: ActorBody {
                kind: "human",
                name: None,
            },
        },
        &[("set-cookie", cookie.as_str())],
    ))
}

/// Ends the session behind the request's cookie. Auth is resolved first, so a
/// missing or invalid credential is a 401; an agent bearer without a cookie
/// still clears (a no-op).
async fn logout(ctx: &RequestContext<'_>) -> AppResult<Response> {
    ctx.auth().await?;
    let cookie = ctx.session_cookie();
    let store = ctx.store();
    delete_session(store.as_ref(), cookie.as_deref()).await?;
    let cleared = serialize_cleared_session_cookie(ctx.cookie_secure());
    Ok(empty_response(
        StatusCode::NO_CONTENT,
        &[("set-cookie", cleared.as_str())],
    ))
}
