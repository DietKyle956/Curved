//! Route modules and the request context the manual dispatcher hands them.
//!
//! The dispatcher owns Node's path splitting: `segments` is exactly
//! `pathname.slice("/api/".length).split("/")`, so a missing segment is
//! `None` while a trailing slash produces an empty string. A module returns
//! `None` to mean "this branch is not mine", which keeps unknown paths at the
//! constant 404 instead of inventing a 405. Authentication is resolved lazily
//! inside a matched branch and cached for that request.

pub mod claims;
pub mod features;
pub mod issues;
pub mod me;
pub mod passkeys;
pub mod projects;
pub mod ready;
pub mod session;

use axum::body::Body;
use axum::http::{HeaderMap, Method};
use curved_application::AppResult;
use curved_application::ports::{Store, WebAuthnConfig};
use percent_encoding::percent_decode_str;
use serde::Serialize;
use std::sync::Mutex;
use tokio::sync::OnceCell;

use crate::app::AppState;
use crate::auth::{self, AuthContext};

/// The human actor echoed by both session-establishing responses
/// (`POST /api/session` and `POST /api/session/passkey`).
#[derive(Serialize)]
pub(crate) struct SessionBody {
    pub(crate) actor: ActorBody,
}

/// The serialized actor shape: `{"type":"human","name":null}`.
#[derive(Serialize)]
pub(crate) struct ActorBody {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) name: Option<String>,
}

/// Everything a route needs from one request. The dispatcher builds it
/// after splitting the raw path; it borrows the request parts for the branch
/// only and never resolves auth before a module asks.
pub struct RequestContext<'a> {
    state: &'a AppState,
    method: &'a Method,
    segments: &'a [&'a str],
    query: &'a str,
    headers: &'a HeaderMap,
    /// The unread request body, handed to the one route that parses it.
    /// `Body` is not `Sync`, so a standard `Mutex` keeps the context `Sync`
    /// across awaits; the guard is never held across one.
    body: Mutex<Option<Body>>,
    auth: OnceCell<AuthContext>,
}

impl<'a> RequestContext<'a> {
    pub(crate) fn new(
        state: &'a AppState,
        method: &'a Method,
        // Kept in the signature for the dispatcher's call site; the context
        // works from `segments` alone and no route reads the raw path.
        _path: &'a str,
        segments: &'a [&'a str],
        query: &'a str,
        headers: &'a HeaderMap,
        body: Body,
    ) -> Self {
        RequestContext {
            state,
            method,
            segments,
            query,
            headers,
            body: Mutex::new(Some(body)),
            auth: OnceCell::new(),
        }
    }

    pub fn state(&self) -> &AppState {
        self.state
    }

    pub fn method(&self) -> &Method {
        self.method
    }

    /// The combined request headers, decoded the way Node does.
    pub(crate) fn headers(&self) -> &HeaderMap {
        self.headers
    }

    /// Takes the request body for the one route that reads it. A second call
    /// returns `None`, so a body is never parsed twice.
    pub fn take_body(&self) -> Option<Body> {
        self.body
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// The configured UI token, compared against a login body's `token`.
    pub fn ui_token(&self) -> &str {
        self.state.ui_token.as_str()
    }

    /// The resolved WebAuthn RP ID and origins every ceremony validates with.
    pub fn webauthn(&self) -> &WebAuthnConfig {
        &self.state.webauthn
    }

    /// Whether the session cookie carries `Secure`.
    pub fn cookie_secure(&self) -> bool {
        self.state.cookie_secure
    }

    /// The raw `curved_session` cookie on this request, already decoded.
    pub fn session_cookie(&self) -> Option<String> {
        auth::session_cookie_from_headers(self.headers)
    }

    /// The read store every route queries. Hides the ports navigation so a
    /// module never names `AppState`'s internals, and returns a fresh pooled
    /// handle per call like `Ports::reader`.
    pub fn store(&self) -> Box<dyn Store> {
        self.state.ports.reader()
    }

    /// `segments[0]`, never absent: an empty path yields one empty segment.
    pub fn resource(&self) -> &str {
        self.segments.first().copied().unwrap_or("")
    }

    /// `segments[1]`; `None` only when the path had no second segment.
    pub fn key(&self) -> Option<&str> {
        self.segments.get(1).copied()
    }

    /// `segments[2]`.
    pub fn action(&self) -> Option<&str> {
        self.segments.get(2).copied()
    }

    /// `segments[index]`; the feature detail route reads its fourth segment.
    pub fn segment(&self, index: usize) -> Option<&str> {
        self.segments.get(index).copied()
    }

    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// `URLSearchParams.get` plus `queryParam`'s empty-value collapse: the
    /// first decoded value, or `None` when absent or empty.
    pub fn query_param(&self, name: &str) -> Option<String> {
        for pair in self.query.split('&') {
            let (raw_name, raw_value) = match pair.split_once('=') {
                Some((raw_name, raw_value)) => (raw_name, raw_value),
                None => (pair, ""),
            };
            if decode_form_component(raw_name) != name {
                continue;
            }
            let value = decode_form_component(raw_value);
            return if value.is_empty() { None } else { Some(value) };
        }
        None
    }

    /// Resolves and caches the request identity. Calling it in an unmatched
    /// branch would turn a missing route into a 401, so modules only call it
    /// once they have committed to a branch.
    pub async fn auth(&self) -> AppResult<AuthContext> {
        let ports = self.state.ports.as_ref();
        let ui_token = self.state.ui_token.as_str();
        let headers = self.headers;
        self.auth
            .get_or_try_init(|| async move { auth::resolve_actor(ports, ui_token, headers).await })
            .await
            .cloned()
    }
}

/// Form-decodes one query component: `+` is a space, percent escapes are
/// UTF-8 lossy, and malformed escapes are left alone like `URLSearchParams`.
fn decode_form_component(raw: &str) -> String {
    let plus_decoded = if raw.contains('+') {
        raw.replace('+', " ")
    } else {
        raw.to_owned()
    };
    percent_decode_str(&plus_decoded)
        .decode_utf8_lossy()
        .into_owned()
}

/// `decodeURIComponent` semantics for one path segment: `+` is literal, every
/// escape must be `%` followed by two hex digits, and the decoded bytes must be
/// valid UTF-8. A malformed escape or invalid UTF-8 returns `None` because
/// JavaScript's `decodeURIComponent` throws a `URIError`, which the HTTP
/// adapter renders as the internal 500.
pub(crate) fn decode_uri_component(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let escape = bytes.get(index + 1..index + 3)?;
            if !escape.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    percent_decode_str(raw)
        .decode_utf8()
        .ok()
        .map(|value| value.into_owned())
}
