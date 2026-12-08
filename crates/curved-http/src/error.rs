//! HTTP status and error-body mapping, ported from
//! `src/adapters/http/errors.ts`.
//!
//! The status table, the `{ "error": { "code", "message" } }` envelope, and the
//! constant route-not-found body live in the HTTP adapter, never in the domain.
//! Unknown paths and method mismatches both use the same body with status 404;
//! there is no 405 and no `Allow` header.

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, HeaderName};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use curved_application::AppError;
use curved_domain::ErrorCode;
use serde::Serialize;

const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
const NOT_FOUND_BODY: &str = r#"{"error":{"code":"not_found","message":"route not found"}}"#;
const INTERNAL_BODY: &str = r#"{"error":{"code":"internal","message":"Internal server error"}}"#;

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    error: ErrorDetail<'a>,
}

#[derive(Serialize)]
struct ErrorDetail<'a> {
    code: &'a str,
    message: &'a str,
}

/// The status a service error code maps to, exactly like `httpStatusFor`.
pub fn status_for(code: ErrorCode) -> StatusCode {
    match code {
        ErrorCode::Validation => StatusCode::BAD_REQUEST,
        ErrorCode::NotAuthenticated => StatusCode::UNAUTHORIZED,
        ErrorCode::ForbiddenTransition => StatusCode::FORBIDDEN,
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::IllegalTransition => StatusCode::CONFLICT,
        ErrorCode::AgentBusy => StatusCode::CONFLICT,
        ErrorCode::NoReadyIssue => StatusCode::CONFLICT,
        ErrorCode::Duplicate => StatusCode::CONFLICT,
        ErrorCode::WebhookNotConfigured => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// The one constant body for an unknown path or method.
pub fn route_not_found() -> Response {
    json_text(StatusCode::NOT_FOUND, NOT_FOUND_BODY)
}

/// Maps a use-case failure to its response. A service error renders its own
/// code and message; anything internal is the fixed 500 body.
pub fn error_response(error: &AppError) -> Response {
    match error {
        AppError::Service(service) => json_response(
            status_for(service.code),
            &ErrorEnvelope {
                error: ErrorDetail {
                    code: service.code.as_str(),
                    message: service.message.as_str(),
                },
            },
            &[],
        ),
        AppError::Internal(_) => json_text(StatusCode::INTERNAL_SERVER_ERROR, INTERNAL_BODY),
    }
}

/// Serializes `payload` as compact JSON with the Node content type and any
/// extra headers supplied by the route.
pub fn json_response<T>(status: StatusCode, payload: &T, headers: &[(&str, &str)]) -> Response
where
    T: Serialize + ?Sized,
{
    match serde_json::to_string(payload) {
        Ok(body) => json_body(status, body, headers),
        Err(_) => json_text(StatusCode::INTERNAL_SERVER_ERROR, INTERNAL_BODY),
    }
}

/// Sends an already-serialized JSON body.
pub fn json_text(status: StatusCode, body: &str) -> Response {
    json_body(status, body.to_owned(), &[])
}

/// Sends an empty body with only the supplied headers, like Node's
/// `new Response(null, { status, headers })`; no content type is added.
pub fn empty_response(status: StatusCode, headers: &[(&str, &str)]) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    let response_headers = response.headers_mut();
    for &(name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            response_headers.append(name, value);
        }
    }
    response
}

fn json_body(status: StatusCode, body: String, headers: &[(&str, &str)]) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let response_headers = response.headers_mut();
    response_headers.insert(CONTENT_TYPE, HeaderValue::from_static(JSON_CONTENT_TYPE));
    for &(name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            response_headers.append(name, value);
        }
    }
    response
}
