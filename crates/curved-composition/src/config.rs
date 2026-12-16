//! Environment configuration for the HTTP entrypoints.
//!
//! The semantics mirror the TypeScript composition root: a `.env` file is
//! loaded without overriding real environment variables, an absent or empty
//! `DATABASE_URL` falls back to the development database, and an absent or
//! empty `PORT` falls back to 4747. WebAuthn origins and the RP ID follow
//! `readWebAuthn`: `CURVED_WEBAUTHN_ORIGINS` wins, then `CURVED_DOMAIN`, then
//! the localhost defaults; `CURVED_WEBAUTHN_RP_ID` overrides the first
//! origin's hostname and must cover every origin.

use std::env;
use std::ffi::OsStr;
use std::path::PathBuf;

use curved_domain::js_trim;

/// The database used when `DATABASE_URL` is unset or empty.
pub const DEFAULT_DATABASE_URL: &str = "postgres://curved:curved@127.0.0.1:55432/curved";

/// The port used when `PORT` is unset or empty.
pub const DEFAULT_PORT: u16 = 4747;

/// Local development origins, used when neither origins nor a domain is set.
pub const DEFAULT_WEBAUTHN_ORIGINS: [&str; 2] = ["http://localhost:4747", "http://localhost:5173"];

/// The process environment the server and healthcheck read.
#[derive(Debug, Clone)]
pub struct Config {
    /// Postgres connection string; never empty.
    pub database_url: String,
    /// The listening port, already validated.
    pub port: u16,
    /// `CURVED_UI_TOKEN` exactly as given; empty means unconfigured.
    pub ui_token: String,
    /// `GITHUB_WEBHOOK_SECRET` exactly as given; empty means unconfigured.
    pub webhook_secret: String,
    /// True when `CURVED_REQUEST_LOG` is exactly `1`.
    pub request_log: bool,
    /// Lowercase WebAuthn RP ID resolved from the origins and its override.
    pub webauthn_rp_id: String,
    /// The resolved origins exactly as `readWebAuthnOrigins` returns them; the
    /// ceremony validates every credential against this list.
    pub webauthn_origins: Vec<String>,
    /// Host authorities the MCP streamable HTTP transport accepts: loopback
    /// hosts plus every configured origin host and the RP ID.
    pub mcp_allowed_hosts: Vec<String>,
    /// `COOKIE_SECURE`: whether session cookies carry `Secure`.
    pub cookie_secure: bool,
    /// `CURVED_WEB_DIST`: an explicit web UI directory; empty means unset, so
    /// the build-profile default applies (debug `web/dist`, release embedded).
    pub web_dist: Option<PathBuf>,
}

impl Config {
    /// Loads `.env` and then reads the environment.
    ///
    /// An invalid `PORT` returns the TypeScript error message verbatim; the
    /// caller decides how to prefix and print it.
    pub fn from_env() -> Result<Self, String> {
        let _ = dotenvy::dotenv();
        Ok(Self {
            database_url: read_database_url(),
            port: read_port()?,
            ui_token: env::var_os("CURVED_UI_TOKEN")
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default(),
            webhook_secret: env::var_os("GITHUB_WEBHOOK_SECRET")
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default(),
            request_log: env::var_os("CURVED_REQUEST_LOG").as_deref() == Some(OsStr::new("1")),
            cookie_secure: read_cookie_secure()?,
            webauthn_rp_id: read_webauthn_rp_id()?,
            webauthn_origins: read_webauthn_origins(),
            mcp_allowed_hosts: read_mcp_allowed_hosts(),
            web_dist: read_web_dist(),
        })
    }
}

/// `DATABASE_URL`, with an empty value treated as unset like `env.X || default`.
fn read_database_url() -> String {
    env::var_os("DATABASE_URL")
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_DATABASE_URL.to_owned())
}

/// `CURVED_WEB_DIST`: an explicit web UI directory, taken verbatim; an empty
/// value means unset so the build-profile default applies.
fn read_web_dist() -> Option<PathBuf> {
    env::var_os("CURVED_WEB_DIST")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// Node treats an absent or empty `PORT` as the default and rejects anything
/// that is not an integer between 1 and 65535.
fn read_port() -> Result<u16, String> {
    let Some(raw) = env::var_os("PORT") else {
        return Ok(DEFAULT_PORT);
    };
    let raw = raw.to_string_lossy();
    if raw.is_empty() {
        return Ok(DEFAULT_PORT);
    }

    raw.trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| format!("PORT must be an integer between 1 and 65535, got \"{raw}\""))
}

/// `COOKIE_SECURE`: absent or empty disables the attribute; `1`/`true` and
/// `0`/`false` are accepted case-insensitively, and anything else is an error.
fn read_cookie_secure() -> Result<bool, String> {
    let raw = env_string("COOKIE_SECURE");
    if raw.is_empty() {
        return Ok(false);
    }
    match raw.to_lowercase().as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(format!(
            "COOKIE_SECURE must be \"1\", \"true\", \"0\", or \"false\", got \"{raw}\""
        )),
    }
}

/// One parsed origin: the canonical `scheme://host[:port]` string and the
/// hostname the RP ID must cover.
struct ParsedOrigin {
    hostname: String,
    origin: String,
}

/// Reads `CURVED_WEBAUTHN_ORIGINS`, then `CURVED_DOMAIN`, then the localhost
/// defaults, exactly like `readWebAuthnOrigins`.
fn read_webauthn_origins() -> Vec<String> {
    let raw = env_string("CURVED_WEBAUTHN_ORIGINS");
    if !js_trim(&raw).is_empty() {
        return raw
            .split(',')
            .map(js_trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let domain = env_string("CURVED_DOMAIN");
    let domain = js_trim(&domain);
    if !domain.is_empty() {
        return vec![format!("https://{domain}")];
    }
    DEFAULT_WEBAUTHN_ORIGINS.map(str::to_owned).to_vec()
}

/// The host authorities the MCP streamable HTTP transport may answer: loopback
/// hosts for local development plus each configured origin hostname and the
/// explicit RP ID when one is set.
fn read_mcp_allowed_hosts() -> Vec<String> {
    let mut hosts = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    for origin in read_webauthn_origins() {
        if let Ok(parsed) = parse_webauthn_origin(&origin) {
            push_host(&mut hosts, parsed.hostname);
        }
    }
    let configured = env_string("CURVED_WEBAUTHN_RP_ID");
    let rp_id = js_trim(&configured).to_lowercase();
    push_host(&mut hosts, rp_id);
    hosts
}

fn push_host(hosts: &mut Vec<String>, host: String) {
    if !host.is_empty() && !hosts.contains(&host) {
        hosts.push(host);
    }
}

/// Resolves the lowercase RP ID: the explicit override or the first origin's
/// hostname, validated to cover every configured origin.
fn read_webauthn_rp_id() -> Result<String, String> {
    let origins = read_webauthn_origins();
    if origins.is_empty() {
        return Err(
            "CURVED_WEBAUTHN_ORIGINS must list at least one http or https origin".to_owned(),
        );
    }
    let parsed = origins
        .iter()
        .map(|origin| parse_webauthn_origin(origin))
        .collect::<Result<Vec<_>, _>>()?;
    let configured = env_string("CURVED_WEBAUTHN_RP_ID");
    let configured = js_trim(&configured);
    let first = parsed.first().ok_or_else(|| {
        "CURVED_WEBAUTHN_ORIGINS must list at least one http or https origin".to_owned()
    })?;
    let rp_id = if configured.is_empty() {
        first.hostname.clone()
    } else {
        configured.to_owned()
    };
    let normalized = rp_id.to_lowercase();
    for origin in &parsed {
        let host = origin.hostname.to_lowercase();
        if host != normalized && !host.ends_with(&format!(".{normalized}")) {
            return Err(format!(
                "CURVED_WEBAUTHN_RP_ID \"{rp_id}\" does not cover origin \"{}\"; the host must equal the RP ID or be a subdomain of it",
                origin.origin
            ));
        }
    }
    Ok(normalized)
}

/// Parses and validates one configured origin without a URL crate: the
/// authority must canonicalize to the raw string minus at most one trailing
/// slash, which is the check `readWebAuthn` performs against `URL.origin`.
fn parse_webauthn_origin(raw: &str) -> Result<ParsedOrigin, String> {
    let invalid = || format!("CURVED_WEBAUTHN_ORIGINS entry \"{raw}\" is not a valid URL");
    let (scheme, rest) = raw.split_once("://").ok_or_else(&invalid)?;
    if !valid_url_scheme(scheme) {
        return Err(invalid());
    }
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        return Err(format!(
            "CURVED_WEBAUTHN_ORIGINS entry \"{raw}\" must use http or https"
        ));
    }

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(invalid());
    }
    let (userinfo, host_port) = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) => (Some(userinfo), host_port),
        None => (None, authority),
    };
    let (host, port) = split_host_port(host_port).ok_or_else(&invalid)?;
    if !valid_host(host) {
        return Err(invalid());
    }
    let hostname = host.to_ascii_lowercase();
    let port = match port.filter(|port| !port.is_empty()) {
        Some(raw_port) => {
            let parsed = raw_port.parse::<u16>().map_err(|_| invalid())?;
            let default = (scheme_lower == "http" && parsed == 80)
                || (scheme_lower == "https" && parsed == 443);
            (!default).then_some(parsed)
        }
        None => None,
    };
    let origin = match port {
        Some(port) => format!("{scheme_lower}://{hostname}:{port}"),
        None => format!("{scheme_lower}://{hostname}"),
    };

    let without_trailing_slash = raw.strip_suffix('/').unwrap_or(raw);
    if userinfo.is_some() || without_trailing_slash != origin.as_str() {
        return Err(format!(
            "CURVED_WEBAUTHN_ORIGINS entry \"{raw}\" must be an origin such as \"https://example.com\", without a path or query"
        ));
    }
    Ok(ParsedOrigin { hostname, origin })
}

fn valid_url_scheme(scheme: &str) -> bool {
    let mut characters = scheme.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    characters
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.'))
}

/// Splits `host[:port]`, supporting bracketed IPv6 literals.
fn split_host_port(authority: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &authority[..=close + 1];
        let after = &rest[close + 1..];
        if after.is_empty() {
            return Some((host, None));
        }
        return Some((host, Some(after.strip_prefix(':')?)));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Some((host, Some(port))),
        Some(_) => None,
        None => Some((authority, None)),
    }
}

/// Rejects hosts a browser URL parser would not keep verbatim in an origin.
fn valid_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if host.starts_with('[') {
        return host.ends_with(']')
            && host[1..host.len() - 1]
                .chars()
                .all(|character| character.is_ascii_hexdigit() || matches!(character, ':' | '.'));
    }
    host.chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_'))
}

fn env_string(name: &str) -> String {
    env::var_os(name)
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default()
}
