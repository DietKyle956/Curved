//! Request authentication, ported from `src/adapters/http/auth.ts`.
//!
//! An `Authorization` header is authoritative: when it is present but invalid
//! the request is rejected even if a valid session cookie accompanies it. Only
//! without that header does the first `curved_session` cookie authenticate.
//! The session row is looked up by SHA-256 hash and must still be unexpired;
//! the cookie itself carries nothing else.

use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, COOKIE, HeaderName, HeaderValue};
use curved_application::ports::Ports;
use curved_application::use_cases::{agents, sessions};
use curved_application::{AppError, AppResult};
use curved_crypto::constant_time_equal;
use curved_domain::{ActorType, ErrorCode, ServiceError, js_trim};
use percent_encoding::percent_decode_str;

/// The browser session cookie name.
pub const SESSION_COOKIE_NAME: &str = "curved_session";

/// The public identity attached to every authenticated HTTP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub kind: ActorType,
    pub name: Option<String>,
}

impl Actor {
    /// The wire string: `human` or `agent`.
    pub const fn type_name(&self) -> &'static str {
        self.kind.as_str()
    }
}

/// The resolved request identity plus the service-layer context it maps to.
/// `agent_name` is only set for agent requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    pub actor: Actor,
    pub service_actor: ActorType,
    pub agent_name: Option<String>,
}

impl AuthContext {
    /// The single human operator, whether resolved from the UI token or a
    /// session cookie.
    pub fn human() -> Self {
        AuthContext {
            actor: Actor {
                kind: ActorType::Human,
                name: None,
            },
            service_actor: ActorType::Human,
            agent_name: None,
        }
    }

    /// An authenticated agent identity.
    pub fn agent(name: String) -> Self {
        AuthContext {
            actor: Actor {
                kind: ActorType::Agent,
                name: Some(name.clone()),
            },
            service_actor: ActorType::Agent,
            agent_name: Some(name),
        }
    }

    /// Rejects every non-human actor with the Node error text.
    pub fn require_human(&self) -> AppResult<()> {
        if self.actor.kind != ActorType::Human {
            return Err(humans_only());
        }
        Ok(())
    }

    /// Rejects every non-agent actor and returns the agent name.
    pub fn require_agent(&self) -> AppResult<String> {
        if self.actor.kind == ActorType::Agent
            && let Some(name) = &self.agent_name
        {
            return Ok(name.clone());
        }
        Err(agents_only())
    }
}

/// Resolves the request identity exactly as `resolveActor` does.
///
/// Bearer credentials are authoritative and never fall back to the cookie.
/// The raw bytes of a present header select this lane even when they are not
/// visible ASCII. A UI bearer compares constant-time over SHA-256 digests; any
/// other bearer is hashed and looked up as an agent token. Without an
/// `Authorization` header the first `curved_session` cookie is validated
/// against the session table. Everything else is `not_authenticated`.
pub async fn resolve_actor(
    ports: &dyn Ports,
    ui_token: &str,
    headers: &HeaderMap,
) -> AppResult<AuthContext> {
    if let Some(value) = combined_header(headers, AUTHORIZATION) {
        let Some(token) = bearer_token(&value) else {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::NotAuthenticated,
                "invalid bearer credentials",
            )));
        };
        if constant_time_equal(token, ui_token) {
            return Ok(AuthContext::human());
        }
        let store = ports.reader();
        let agent = agents::authenticate_agent(store.as_ref(), token).await?;
        return Ok(AuthContext::agent(agent.name));
    }

    resolve_session_actor(ports, headers).await
}

/// Resolves an agent from an `Authorization: Bearer <agent token>` header for
/// the MCP endpoint. A missing header is `not_authenticated` (the session
/// cookie lane is not accepted), a UI-token bearer is `forbidden_transition`,
/// and any other bearer is looked up as an agent token.
pub async fn resolve_agent_bearer(
    ports: &dyn Ports,
    ui_token: &str,
    headers: &HeaderMap,
) -> AppResult<AuthContext> {
    if combined_header(headers, AUTHORIZATION).is_none() {
        return Err(authentication_required());
    }
    let auth = resolve_actor(ports, ui_token, headers).await?;
    auth.require_agent()?;
    Ok(auth)
}

/// Resolves the identity from the session cookie only, never from
/// `Authorization`.
///
/// `GET /api/events` uses this lane (`auth.ts:113-128`): a valid bearer is not
/// enough, and a bearer-only request is the same `not_authenticated` 401 as a
/// request with no credentials at all. The first `curved_session` cookie is
/// hashed and matched against an unexpired session row.
pub async fn resolve_session_actor(
    ports: &dyn Ports,
    headers: &HeaderMap,
) -> AppResult<AuthContext> {
    let cookie_header = combined_header(headers, COOKIE);
    let Some(cookie) = first_cookie(cookie_header.as_deref(), SESSION_COOKIE_NAME) else {
        return Err(authentication_required());
    };
    let store = ports.reader();
    sessions::authenticate_session(store.as_ref(), &cookie).await?;
    Ok(AuthContext::human())
}

/// The combined value of every header with this name, as Node's `Headers.get`
/// does for headers other than `set-cookie`.
///
/// Node hands header bytes to JavaScript as latin-1 code points, so a value
/// that is not visible ASCII still becomes a string (for example the bytes of
/// `café` become `cafÃ©`). `to_str` would instead fail and make the header look
/// absent, which would wrongly fall back to the session cookie; presence alone
/// must commit the request to the bearer lane.
pub(crate) fn combined_header(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    let mut combined = latin1(first);
    for value in values {
        combined.push_str(", ");
        combined.push_str(&latin1(value));
    }
    Some(combined)
}

/// Decodes header bytes the way Node does: every byte is one code point.
fn latin1(value: &HeaderValue) -> String {
    value
        .as_bytes()
        .iter()
        .map(|&byte| char::from(byte))
        .collect()
}

/// Parses the `Bearer <token>` shape: case-insensitive scheme, at least one
/// space or tab, then a single token with no whitespace. The header value is
/// trimmed first, mirroring the TypeScript regular expression.
fn bearer_token(raw: &str) -> Option<&str> {
    let trimmed = js_trim(raw);
    let scheme = "bearer";
    let prefix = trimmed.get(..scheme.len())?;
    if !prefix.eq_ignore_ascii_case(scheme) {
        return None;
    }
    let rest = &trimmed[scheme.len()..];
    let mut characters = rest.chars();
    if !matches!(characters.next(), Some(' ' | '\t')) {
        return None;
    }
    let token = rest.trim_start_matches([' ', '\t']);
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return None;
    }
    Some(token)
}

/// Parses a Cookie header into first-occurrence name/value pairs; malformed
/// pairs and duplicate names are skipped, matching `parseCookies`.
pub fn parse_cookies(header: Option<&str>) -> Vec<(String, String)> {
    let mut cookies: Vec<(String, String)> = Vec::new();
    let Some(header) = header else {
        return cookies;
    };
    for pair in header.split(';') {
        let Some(separator) = pair.find('=') else {
            continue;
        };
        let name = js_trim(&pair[..separator]);
        if name.is_empty() || cookies.iter().any(|(existing, _)| existing == name) {
            continue;
        }
        let raw_value = js_trim(&pair[separator + 1..]);
        let value = decode_cookie_value(raw_value);
        cookies.push((name.to_owned(), value));
    }
    cookies
}

/// The first value for `name`, already decoded.
pub fn first_cookie(header: Option<&str>, name: &str) -> Option<String> {
    parse_cookies(header)
        .into_iter()
        .find(|(cookie_name, _)| cookie_name == name)
        .map(|(_, value)| value)
}

/// The `set-cookie` value for a fresh login, attribute order matching Node's.
pub fn serialize_session_cookie(value: &str, secure: bool) -> String {
    let mut cookie = format!(
        "{SESSION_COOKIE_NAME}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}",
        sessions::SESSION_MAX_AGE_SECONDS
    );
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// The `set-cookie` value that clears the browser session.
pub fn serialize_cleared_session_cookie(secure: bool) -> String {
    let mut cookie = format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// The request's `curved_session` cookie, or `None` when absent. Re-parsed
/// from the raw header, independent of the authentication lane.
pub fn session_cookie_from_headers(headers: &HeaderMap) -> Option<String> {
    let header = combined_header(headers, COOKIE);
    first_cookie(header.as_deref(), SESSION_COOKIE_NAME)
}

/// `decodeURIComponent` semantics: percent-decode as UTF-8, but fall back to
/// the raw value when the input has a malformed escape or invalid UTF-8.
fn decode_cookie_value(raw: &str) -> String {
    if has_malformed_percent(raw) {
        return raw.to_owned();
    }
    match percent_decode_str(raw).decode_utf8() {
        Ok(decoded) => decoded.into_owned(),
        Err(_) => raw.to_owned(),
    }
}

/// True when a `%` is not followed by exactly two ASCII hex digits, which
/// makes `decodeURIComponent` throw.
fn has_malformed_percent(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let malformed = index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit();
            if malformed {
                return true;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    false
}

fn authentication_required() -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::NotAuthenticated,
        "authentication required",
    ))
}

fn humans_only() -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::ForbiddenTransition,
        "this action is restricted to humans",
    ))
}

fn agents_only() -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::ForbiddenTransition,
        "this action is restricted to agents",
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        bearer_token, first_cookie, parse_cookies, serialize_cleared_session_cookie,
        serialize_session_cookie,
    };

    #[test]
    fn session_cookie_matches_node_attributes() {
        assert_eq!(
            serialize_session_cookie("abc", false),
            "curved_session=abc; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000"
        );
        assert_eq!(
            serialize_session_cookie("abc", true),
            "curved_session=abc; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000; Secure"
        );
    }

    #[test]
    fn cleared_session_cookie_matches_node_attributes() {
        assert_eq!(
            serialize_cleared_session_cookie(false),
            "curved_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"
        );
        assert_eq!(
            serialize_cleared_session_cookie(true),
            "curved_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Secure"
        );
    }

    #[test]
    fn bearer_scheme_is_case_insensitive_and_needs_a_separator() {
        assert_eq!(bearer_token("Bearer abc"), Some("abc"));
        assert_eq!(bearer_token("  bearer\tabc  "), Some("abc"));
        assert_eq!(bearer_token("BEARER abc"), Some("abc"));
        assert_eq!(bearer_token("Bearerabc"), None);
        assert_eq!(bearer_token("Bearer   "), None);
        assert_eq!(bearer_token("Bearer a b"), None);
        assert_eq!(bearer_token("Basic abc"), None);
    }

    #[test]
    fn cookie_parsing_decodes_and_keeps_first_occurrence() {
        let cookies = parse_cookies(Some("curved_session=a%20b; curved_session=later; x"));
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0], ("curved_session".to_owned(), "a b".to_owned()));
    }

    #[test]
    fn malformed_percent_falls_back_to_raw() {
        assert_eq!(
            first_cookie(Some("curved_session=a%ZZb"), "curved_session").as_deref(),
            Some("a%ZZb")
        );
    }
}
