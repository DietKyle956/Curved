//! The GitHub webhook route, ported from `handleWebhook` in
//! `src/adapters/http/app.ts`.
//!
//! The order is Node's: a non-POST method is the constant 404 before anything
//! else, a blank secret is a 503 without touching the body, the body is read
//! and capped at 1 MiB in UTF-16 code units, the `X-Hub-Signature-256` header
//! must match the HMAC of the decoded text, and only then is the payload
//! parsed and handed to the use case. There is no content-type requirement and
//! no delivery-id deduplication.

use axum::body::{Body, to_bytes};
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::HeaderName;
use axum::http::request::Parts;
use axum::response::Response;
use curved_application::use_cases::github::apply_pull_request_event;
use curved_application::{AppError, AppResult};
use curved_crypto::constant_time_equal;
use curved_domain::{ErrorCode, ServiceError};
use serde::Serialize;
use serde_json::Value;

use crate::app::AppState;
use crate::auth::combined_header;
use crate::body::{JSON_BODY_LIMIT_BYTES, validation_error};
use crate::error::{json_response, route_not_found};

/// The read cap handed to `to_bytes`. Three UTF-16 code units cost at most
/// nine UTF-8 bytes, so one MiB of text can never exceed this ceiling.
const READ_LIMIT_BYTES: usize = 8 * 1024 * 1024;

const SIGNATURE_HEADER: HeaderName = HeaderName::from_static("x-hub-signature-256");
const EVENT_HEADER: HeaderName = HeaderName::from_static("x-github-event");

const TOO_LARGE: &str = "request body must be at most 1 MiB";
const INVALID_JSON: &str = "webhook body must be valid JSON";
const SIGNATURE_MISMATCH: &str = "webhook signature mismatch";
const NOT_CONFIGURED: &str = "GITHUB_WEBHOOK_SECRET is not configured";

#[derive(Serialize)]
struct AppliedBody {
    ok: bool,
}

#[derive(Serialize)]
struct IgnoredBody {
    ok: bool,
    ignored: bool,
}

/// Verifies and applies one GitHub webhook delivery.
pub async fn handle(state: &AppState, parts: &Parts, body: Body) -> AppResult<Response> {
    if parts.method != Method::POST {
        return Ok(route_not_found());
    }

    let secret = &state.webhook_secret;
    if secret.trim().is_empty() {
        return Err(webhook_not_configured());
    }

    let bytes = match to_bytes(body, READ_LIMIT_BYTES).await {
        Ok(bytes) => bytes,
        Err(error) => {
            if std::error::Error::source(&error)
                .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
            {
                return Err(validation_error(TOO_LARGE));
            }
            return Err(AppError::internal(error));
        }
    };

    let text = String::from_utf8_lossy(&bytes);
    if text.encode_utf16().count() > JSON_BODY_LIMIT_BYTES {
        return Err(validation_error(TOO_LARGE));
    }

    let expected = curved_github::signature(secret.as_bytes(), text.as_bytes());
    let provided = combined_header(&parts.headers, SIGNATURE_HEADER).unwrap_or_default();
    if !constant_time_equal(&provided, &expected) {
        return Err(not_authenticated());
    }

    let payload: Value = serde_json::from_str(&text).map_err(|_| validation_error(INVALID_JSON))?;

    let event = combined_header(&parts.headers, EVENT_HEADER);
    let applied =
        apply_pull_request_event(state.ports.as_ref(), event.as_deref(), &payload).await?;

    let response = match applied {
        Some(_) => json_response(StatusCode::OK, &AppliedBody { ok: true }, &[]),
        None => json_response(
            StatusCode::OK,
            &IgnoredBody {
                ok: true,
                ignored: true,
            },
            &[],
        ),
    };
    Ok(response)
}

fn webhook_not_configured() -> AppError {
    ServiceError::new(ErrorCode::WebhookNotConfigured, NOT_CONFIGURED).into()
}

fn not_authenticated() -> AppError {
    ServiceError::new(ErrorCode::NotAuthenticated, SIGNATURE_MISMATCH).into()
}
