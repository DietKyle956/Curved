//! Read-route modules and the request context the manual dispatcher hands
//! them.
//!
//! The dispatcher owns Node's path splitting: `segments` is exactly
//! `pathname.slice("/api/".length).split("/")`, so a missing segment is
//! `None` while a trailing slash produces an empty string. A module returns
//! `None` to mean "this branch is not mine", which keeps unknown paths at the
//! constant 404 instead of inventing a 405. Authentication is resolved lazily
//! inside a matched branch and cached for that request.

pub mod features;
pub mod issues;
pub mod me;
pub mod passkeys;
pub mod projects;
pub mod ready;

use axum::http::{HeaderMap, Method};
use curved_application::AppResult;
use curved_application::ports::Store;
use percent_encoding::percent_decode_str;
use tokio::sync::OnceCell;

use crate::app::AppState;
use crate::auth::{self, AuthContext};

/// Everything a read route needs from one request. The dispatcher builds it
/// after splitting the raw path; it borrows the request parts for the branch
/// only and never resolves auth before a module asks.
pub struct RequestContext<'a> {
    state: &'a AppState,
    method: &'a Method,
    segments: &'a [&'a str],
    query: &'a str,
    headers: &'a HeaderMap,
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
    ) -> Self {
        RequestContext {
            state,
            method,
            segments,
            query,
            headers,
            auth: OnceCell::new(),
        }
    }

    pub fn state(&self) -> &AppState {
        self.state
    }

    pub fn method(&self) -> &Method {
        self.method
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
