//! Binary-level contract for the `POST`/`DELETE /api/session` routes.
//!
//! Like `http_reads.rs`, every case drives the real `curved serve` child over a
//! raw loopback socket against a freshly migrated throwaway database, so the
//! assertions pin the bytes a browser sees: the actor envelope, the
//! `set-cookie` attribute order, and the exact rejection messages produced by
//! `readJsonBody` and `resolveActor` in the Node contract.

mod http_support;

use curved_testing::TestDb;
use http_support::*;
use serde_json::json;

/// A seeded cookie value: 32 base64url characters, like a real nonce.
const SEEDED_COOKIE: &str = "abcdefghijklmnopqrstuvwxyzABCDEF";
/// A well-formed cookie value with no matching session row.
const UNSEEDED_COOKIE: &str = "ZYXWVUTSRQPONMLKJIHGFEDCBAzyxwvu";
/// The decoded form of `caf%C3%A9`, spelled as a PostgreSQL unicode literal so
/// the expectation does not depend on how this file is encoded.
const CAFE_SQL: &str = r"U&'caf\00e9'";

/// The `token_hash` expression for one cookie value, matching the SHA-256 token
/// codec the application stores. `value_sql` is a SQL string expression.
fn token_hash(value_sql: &str) -> String {
    format!("encode(sha256(convert_to({value_sql}, 'UTF8')), 'hex')")
}

/// Inserts one `token`-method session row for `value_sql`.
async fn seed_session(db: &TestDb, value_sql: &str, expires_at: &str) {
    let sql = format!(
        "insert into auth_sessions (token_hash, method, created_at, expires_at)\n\
         values ({}, 'token', least(now(), {expires_at} - interval '1 second'), {expires_at});",
        token_hash(value_sql)
    );
    db.execute(&sql).await.expect("seed a session row");
}

fn login_body(token: &str) -> String {
    format!(r#"{{"token":"{token}"}}"#)
}

fn cookie(name_value: &str) -> String {
    format!("curved_session={name_value}")
}

/// The value of the single `set-cookie` header, without its attributes.
fn cookie_value(response: &HttpResponse) -> String {
    let (name, value) = header_parts(response);
    assert_eq!(name, "curved_session");
    value
}

/// Splits the single `set-cookie` header into its name/value pair.
fn header_parts(response: &HttpResponse) -> (String, String) {
    let set_cookie = only_set_cookie(response);
    let (pair, attributes) = set_cookie.split_once(';').expect("cookie attributes");
    assert!(
        attributes.starts_with(" HttpOnly"),
        "cookie attributes keep Node's order: {set_cookie}"
    );
    let (name, value) = pair.split_once('=').expect("cookie name/value");
    (name.to_owned(), value.to_owned())
}

/// Asserts exactly one `set-cookie` header and returns its full value.
fn only_set_cookie(response: &HttpResponse) -> &str {
    let cookies: Vec<&str> = response
        .headers
        .iter()
        .filter(|(name, _)| name == "set-cookie")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(cookies.len(), 1, "exactly one set-cookie: {cookies:?}");
    cookies[0]
}

fn assert_no_set_cookie(response: &HttpResponse) {
    assert!(
        response.header("set-cookie").is_none(),
        "unexpected set-cookie on a rejection: {:?}",
        response.headers
    );
}

/// A 32-character base64url nonce, the shape `mint_nonce` produces.
fn assert_nonce(value: &str) {
    assert_eq!(value.len(), 32, "the cookie carries a 32-character nonce");
    assert!(
        value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "the nonce is base64url: {value}"
    );
}

#[tokio::test]
async fn login_returns_the_human_actor_and_sets_the_session_cookie() {
    let db = fresh_db("http_sessions_login").await;
    let server = Server::start(&db);

    let response = server.request(
        "POST",
        "/api/session",
        &[("Content-Type", "application/json")],
        Some(login_body(UI_TOKEN).as_bytes()),
    );

    // The body is the frozen serialization of `{ actor: { type, name } }`.
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some(JSON_CONTENT_TYPE));
    assert_eq!(response.body, r#"{"actor":{"type":"human","name":null}}"#);

    let set_cookie = only_set_cookie(&response);
    let (name, value) = header_parts(&response);
    assert_eq!(name, "curved_session");
    assert_nonce(&value);
    assert_eq!(
        set_cookie,
        format!("curved_session={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000"),
        "the login cookie keeps Node's attribute order and omits Secure"
    );

    // The minted cookie authenticates the human lane on the next request.
    assert_json(
        &server.call("GET", "/api/me", None, Some(&cookie(&value))),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn login_rejections_never_set_a_cookie() {
    let db = fresh_db("http_sessions_login_errors").await;
    let server = Server::start(&db);
    let json_type = ("Content-Type", "application/json");

    // A well-formed body with the wrong token is a 401, not a 400.
    let response = server.request(
        "POST",
        "/api/session",
        &[json_type],
        Some(login_body("not-the-ui-token").as_bytes()),
    );
    assert_json(&response, 401, &not_authenticated("token is not valid"));
    assert_no_set_cookie(&response);

    // An empty body reads as `{}` without a content-type check: a 401.
    let response = server.request("POST", "/api/session", &[("Content-Length", "0")], None);
    assert_json(&response, 401, &not_authenticated("token is not valid"));
    assert_no_set_cookie(&response);

    // `optionalStringField` rejects any present non-string, including numbers.
    let response = server.request(
        "POST",
        "/api/session",
        &[json_type],
        Some(br#"{"token":1}"#),
    );
    assert_json(
        &response,
        400,
        &json!({"error": {"code": "validation", "message": "\"token\" must be a string"}}),
    );
    assert_no_set_cookie(&response);

    // A non-empty body must announce JSON before the token is even compared.
    let response = server.request(
        "POST",
        "/api/session",
        &[("Content-Type", "text/plain")],
        Some(login_body(UI_TOKEN).as_bytes()),
    );
    assert_json(
        &response,
        400,
        &json!({"error": {"code": "validation", "message": "request body must be sent with Content-Type application/json"}}),
    );
    assert_no_set_cookie(&response);

    let response = server.request("POST", "/api/session", &[json_type], Some(br#"{"token":"#));
    assert_json(
        &response,
        400,
        &json!({"error": {"code": "validation", "message": "request body must be valid JSON"}}),
    );
    assert_no_set_cookie(&response);

    for body in [&br#"[]"#[..], &br#"null"#[..]] {
        let response = server.request("POST", "/api/session", &[json_type], Some(body));
        assert_json(
            &response,
            400,
            &json!({"error": {"code": "validation", "message": "request body must be a JSON object"}}),
        );
        assert_no_set_cookie(&response);
    }

    // A declared length over 1 MiB rejects before the body is read, so the
    // header is sent with no bytes behind it.
    let response = server.request(
        "POST",
        "/api/session",
        &[("Content-Length", "1048577")],
        None,
    );
    assert_json(
        &response,
        400,
        &json!({"error": {"code": "validation", "message": "request body must be at most 1 MiB"}}),
    );
    assert_no_set_cookie(&response);

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn undeclared_oversized_chunked_body_is_rejected() {
    let db = fresh_db("http_sessions_oversized_chunk").await;
    let server = Server::start(&db);

    // Without a declared length the cap can only trip in the collector, after
    // the chunks are read. One 3.2 MB chunk exceeds 1 MiB in both UTF-8 bytes
    // and UTF-16 code units, which is the Node `text.length` rejection too.
    let payload = vec![b'a'; 3_200_000];
    let mut framed = format!("{:x}\r\n", payload.len()).into_bytes();
    framed.extend_from_slice(&payload);
    framed.extend_from_slice(b"\r\n0\r\n\r\n");

    let response = server.request(
        "POST",
        "/api/session",
        &[
            ("Content-Type", "application/json"),
            ("Transfer-Encoding", "chunked"),
        ],
        Some(&framed),
    );
    assert_json(
        &response,
        400,
        &json!({"error": {"code": "validation", "message": "request body must be at most 1 MiB"}}),
    );
    assert_no_set_cookie(&response);

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn login_ignores_the_authorization_header() {
    let db = fresh_db("http_sessions_login_bearer").await;
    let server = Server::start(&db);

    // Login establishes the credential itself; a bogus bearer must not make it
    // fail the way an authenticated route would.
    let response = server.request(
        "POST",
        "/api/session",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer garbage"),
        ],
        Some(login_body(UI_TOKEN).as_bytes()),
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some(JSON_CONTENT_TYPE));
    assert_eq!(response.body, r#"{"actor":{"type":"human","name":null}}"#);
    assert_nonce(&cookie_value(&response));

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn logout_clears_the_cookie_and_invalidates_the_session() {
    let db = fresh_db("http_sessions_logout").await;
    let server = Server::start(&db);

    let login = server.request(
        "POST",
        "/api/session",
        &[("Content-Type", "application/json")],
        Some(login_body(UI_TOKEN).as_bytes()),
    );
    assert_eq!(login.status, 200);
    let session = cookie(&cookie_value(&login));

    // The cookie works, so the 401 after logout proves the row was deleted
    // rather than never existing.
    assert_json(
        &server.call("GET", "/api/me", None, Some(&session)),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );

    let response = server.call("DELETE", "/api/session", None, Some(&session));
    assert_eq!(response.status, 204);
    assert_eq!(response.body, "");
    assert_eq!(response.header("content-type"), None);
    assert_eq!(
        only_set_cookie(&response),
        "curved_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"
    );

    assert_json(
        &server.call("GET", "/api/me", None, Some(&session)),
        401,
        &not_authenticated("authentication required"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn logout_requires_a_live_session_and_never_clears_without_one() {
    let db = fresh_db("http_sessions_logout_auth").await;
    seed_session(
        &db,
        &format!("'{SEEDED_COOKIE}'"),
        "now() + interval '1 day'",
    )
    .await;
    seed_session(&db, "'expired-cookie'", "now() - interval '1 day'").await;
    let server = Server::start(&db);
    let live = cookie(SEEDED_COOKIE);

    // Auth is resolved before the session row is touched.
    let response = server.call("DELETE", "/api/session", None, None);
    assert_json(
        &response,
        401,
        &not_authenticated("authentication required"),
    );
    assert_no_set_cookie(&response);

    // An expired row never authenticates, so there is nothing to clear.
    let expired = cookie("expired-cookie");
    let response = server.call("DELETE", "/api/session", None, Some(&expired));
    assert_json(
        &response,
        401,
        &not_authenticated("authentication required"),
    );
    assert_no_set_cookie(&response);

    // A present Authorization header is authoritative: the bogus bearer
    // rejects the request and the valid cookie row is left intact.
    let response = server.call(
        "DELETE",
        "/api/session",
        Some(&bearer("not-a-real-token")),
        Some(&live),
    );
    assert_json(
        &response,
        401,
        &not_authenticated("agent token is not valid"),
    );
    assert_no_set_cookie(&response);
    assert_json(
        &server.call("GET", "/api/me", None, Some(&live)),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn secure_cookie_attribute_follows_configuration() {
    let db = fresh_db("http_sessions_secure").await;
    let server = Server::start_with(
        &db,
        ServerOptions {
            ui_token: UI_TOKEN.to_owned(),
            cookie_secure: Some("1".to_owned()),
            webhook_secret: None,
            web_dist: None,
        },
    );

    let login = server.request(
        "POST",
        "/api/session",
        &[("Content-Type", "application/json")],
        Some(login_body(UI_TOKEN).as_bytes()),
    );
    assert_eq!(login.status, 200);
    let value = cookie_value(&login);
    assert_nonce(&value);
    assert_eq!(
        only_set_cookie(&login),
        format!("curved_session={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000; Secure")
    );

    let logout = server.call("DELETE", "/api/session", None, Some(&cookie(&value)));
    assert_eq!(logout.status, 204);
    assert_eq!(
        only_set_cookie(&logout),
        "curved_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Secure"
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn cookie_parsing_matches_node_decoding_end_to_end() {
    let db = fresh_db("http_sessions_cookie_parsing").await;
    seed_session(&db, CAFE_SQL, "now() + interval '1 day'").await;
    seed_session(&db, "'%ZZ'", "now() + interval '1 day'").await;
    let server = Server::start(&db);
    let human = json!({"actor": {"type": "human", "name": null}});

    // `decodeURIComponent` recovers the UTF-8 value before hashing.
    assert_json(
        &server.call("GET", "/api/me", None, Some(&cookie("caf%C3%A9"))),
        200,
        &human,
    );

    // Surrounding whitespace is trimmed before decoding, so the percent escape
    // still resolves to the same stored value.
    assert_json(
        &server.call("GET", "/api/me", None, Some(&cookie("  caf%C3%A9  "))),
        200,
        &human,
    );

    // Only the first occurrence counts; the bogus first value wins and the
    // valid second one is ignored.
    let duplicates = format!("{}; {}", cookie(UNSEEDED_COOKIE), cookie("caf%C3%A9"));
    assert_json(
        &server.call("GET", "/api/me", None, Some(&duplicates)),
        401,
        &not_authenticated("authentication required"),
    );

    // A malformed escape makes `decodeURIComponent` throw and the raw value is
    // used as-is.
    assert_json(
        &server.call("GET", "/api/me", None, Some(&cookie("%ZZ"))),
        200,
        &human,
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn session_routes_keep_the_constant_404_shape() {
    let db = fresh_db("http_sessions_route_shape").await;
    let server = Server::start(&db);

    // The method switch lives inside the matched branch: only POST and DELETE
    // exist, and a mismatch is the constant body rather than a 405.
    for method in ["GET", "PATCH", "OPTIONS"] {
        assert_json(
            &server.call(method, "/api/session", None, None),
            404,
            &route_not_found(),
        );
    }

    // Unknown keys and the empty trailing segment are the same 404 without an
    // auth lookup.
    for path in ["/api/session/x", "/api/session/"] {
        assert_json(
            &server.call("GET", path, None, None),
            404,
            &route_not_found(),
        );
    }

    drop(server);
    db.drop().await.expect("drop test database");
}
