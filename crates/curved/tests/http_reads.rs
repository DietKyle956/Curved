//! Binary-level contract for the B1 read routes.
//!
//! Every case starts the real `curved serve` binary against a freshly migrated
//! throwaway database and speaks HTTP/1.1 over a raw loopback socket, so the
//! assertions pin what a browser or Caddy sees rather than any internal helper.
//! The expected bodies follow the Node contract recorded in
//! `test/parity/golden/http-api.json` and `http-edge.json`; timestamps are
//! normalized to `<timestamp>` exactly as the parity harness does.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use curved_testing::TestDb;
use serde_json::{Value, json};

const UI_TOKEN: &str = "http-reads-ui-token";
/// A 32-character base64url nonce, the shape a real session cookie carries.
const SESSION_COOKIE: &str = "abcdefghijklmnopqrstuvwxyzABCDEF";
const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";

fn curved() -> Command {
    Command::new(env!("CARGO_BIN_EXE_curved"))
}

fn empty_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "curved-http-reads-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create an empty working directory");
    dir
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a free port");
    let port = listener
        .local_addr()
        .expect("free port local address")
        .port();
    drop(listener);
    port
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

async fn fresh_db(label: &str) -> TestDb {
    TestDb::create(label).await.expect("create test database")
}

/// Seeds the read-model fixture used by the payload, passkey, and identity
/// cases. Returns the raw `crv_` token for the `alice` agent.
async fn seeded_db(label: &str) -> (TestDb, String) {
    let db = fresh_db(label).await;
    // Issues reference `agents` by name, so the agent row must exist first.
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");
    // A valid token-method session row so the cookie lane authenticates. The
    // constant carries no quotes, so it is safe inside the SQL literal.
    let sql = format!(
        "{SEED_SQL}\ninsert into auth_sessions (token_hash, method, expires_at)\n\
         values (encode(sha256(convert_to('{SESSION_COOKIE}', 'UTF8')), 'hex'),\n\
         'token', now() + interval '1 day');"
    );
    db.execute(&sql).await.expect("seed the read model");

    (db, agent_token)
}

/// Three projects, nine issues (one spec with two children), three features,
/// and two passkeys. Ids are fixed so the expected JSON is deterministic.
const SEED_SQL: &str = r#"
insert into projects (id, key, name, next_number, archived_at)
overriding system value values
  (1, 'TAC', 'Tactics', 10, null),
  (2, 'DEL', 'Delete me', 1, null),
  (3, 'ARC', 'Archived', 1, now());

-- Rows are deliberately out of number order where ordering matters: children
-- sort by number (TAC-9 before TAC-6 in insertion order) and events sort by id
-- (the comment with id 8 is inserted before the one with id 7).
insert into issues
  (id, project_id, number, key, title, description, status, is_spec, priority,
   parent_id, claimed_by)
overriding system value values
  (1, 1, 1, 'TAC-1', 'Blocked work', '', 'todo', false, 1, null, null),
  (2, 1, 2, 'TAC-2', 'First issue', 'A first issue', 'backlog', false, 2, null, null),
  (3, 1, 3, 'TAC-3', 'Active work', '', 'in_progress', false, 2, null, 'alice'),
  (4, 1, 4, 'TAC-4', 'Finished work', '', 'done', false, 3, null, null),
  (5, 1, 5, 'TAC-5', 'Spec work', '', 'todo', true, 3, null, null),
  (9, 1, 9, 'TAC-9', 'Spec sibling', '', 'backlog', false, 4, 5, null),
  (6, 1, 6, 'TAC-6', 'Spec child', '', 'todo', false, 3, 5, null),
  (7, 1, 7, 'TAC-7', 'Waiting work', '', 'backlog', false, 4, null, null),
  (8, 1, 8, 'TAC-8', 'Blocked done', '', 'done', false, 4, null, null);

insert into issue_events (id, issue_id, kind, actor_type, from_status, to_status, body)
overriding system value values
  (1, 1, 'created', 'human', null, 'todo', null),
  (2, 2, 'created', 'human', null, 'backlog', null),
  (3, 3, 'created', 'human', null, 'in_progress', null),
  (4, 4, 'created', 'human', null, 'done', null),
  (5, 5, 'created', 'human', null, 'todo', null),
  (6, 6, 'created', 'human', null, 'todo', null),
  (8, 5, 'comment', 'human', null, null, 'second note'),
  (7, 5, 'comment', 'human', null, null, 'first note');

insert into labels (id, project_id, name)
overriding system value values
  (1, 1, 'ui'),
  (2, 1, 'api'),
  (3, 1, 'docs');

insert into issue_labels (issue_id, label_id) values
  (5, 1),
  (5, 3),
  (5, 2);

insert into issue_relations (blocking_issue_id, blocked_issue_id) values
  (5, 8),
  (5, 7),
  (4, 5),
  (2, 5);

insert into project_features (id, project_id, number, title, description, status)
overriding system value values
  (3, 1, 3, 'Pause', '', 'done'),
  (1, 1, 1, 'Ship it', '', 'planned'),
  (2, 1, 2, 'Polish', '', 'in_progress');

insert into passkey_credentials
  (id, public_key, counter, transports, device_type, backed_up, nickname, rp_id)
values
  ('cred-1', '\x00'::bytea, 0, array['internal'], 'singleDevice', false, 'Phone', 'localhost'),
  ('cred-old', '\x00'::bytea, 0, array['internal'], 'singleDevice', false, 'Old', 'old.example');
"#;

/// One running `curved serve` child on an ephemeral loopback port.
struct Server {
    child: Child,
    port: u16,
    dir: PathBuf,
    _lines: LineReader,
}

impl Server {
    fn start(db: &TestDb) -> Self {
        let dir = empty_dir("serve");
        let port = free_port();
        let mut child = curved()
            .arg("serve")
            .current_dir(&dir)
            .env_clear()
            .env("DATABASE_URL", db.url())
            .env("PORT", port.to_string())
            .env("CURVED_UI_TOKEN", UI_TOKEN)
            .env("CURVED_WEBAUTHN_RP_ID", "localhost")
            .env("CURVED_WEBAUTHN_ORIGINS", "http://localhost:4747")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn curved serve");

        let lines = LineReader::new(child.stdout.take().expect("serve stdout pipe"));
        assert_eq!(
            lines.next_line(),
            format!("curved listening on http://127.0.0.1:{port}\n")
        );

        Self {
            child,
            port,
            dir,
            _lines: lines,
        }
    }

    /// Issues one request and reads the response to EOF.
    fn call(
        &self,
        method: &str,
        path: &str,
        authorization: Option<&str>,
        cookie: Option<&str>,
    ) -> HttpResponse {
        let address = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
            .expect("connect to the server");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("write timeout");

        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
            self.port
        );
        if let Some(value) = authorization {
            request.push_str(&format!("Authorization: {value}\r\n"));
        }
        if let Some(value) = cookie {
            request.push_str(&format!("Cookie: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .expect("send the request");

        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).expect("read the response");
        parse_response(bytes)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Reads the child's stdout one line at a time without blocking the test.
struct LineReader {
    receiver: Receiver<String>,
}

impl LineReader {
    fn new(stdout: ChildStdout) -> Self {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if sender.send(format!("{line}\n")).is_err() {
                    break;
                }
            }
        });
        Self { receiver }
    }

    fn next_line(&self) -> String {
        self.receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("the server wrote a line within 10 seconds")
    }
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }
}

fn parse_response(bytes: Vec<u8>) -> HttpResponse {
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("the response has a header terminator");
    let head = std::str::from_utf8(&bytes[..split]).expect("headers are UTF-8");
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("a numeric status line");

    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }

    let raw_body = &bytes[split + 4..];
    let chunked = headers.iter().any(|(name, value)| {
        name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked")
    });
    let body_bytes = if chunked {
        decode_chunked(raw_body)
    } else {
        raw_body.to_vec()
    };
    let body = String::from_utf8(body_bytes).expect("the response body is UTF-8");

    HttpResponse {
        status,
        headers,
        body,
    }
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    while let Some(end) = body.windows(2).position(|window| window == b"\r\n") {
        let line = std::str::from_utf8(&body[..end]).expect("chunk size is ASCII");
        let size_text = line.split(';').next().unwrap_or(line).trim();
        let size = usize::from_str_radix(size_text, 16).expect("a hexadecimal chunk size");
        body = &body[end + 2..];
        if size == 0 {
            break;
        }
        decoded.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    decoded
}

fn normalize_timestamps(value: &mut Value) {
    match value {
        Value::String(text) if is_iso_timestamp(text) => *text = "<timestamp>".to_owned(),
        Value::Array(items) => {
            for item in items {
                normalize_timestamps(item);
            }
        }
        Value::Object(map) => {
            for value in map.values_mut() {
                normalize_timestamps(value);
            }
        }
        _ => {}
    }
}

fn is_iso_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.len() == 24
        && text.ends_with('Z')
        && bytes.get(4) == Some(&b'-')
        && bytes.get(7) == Some(&b'-')
        && bytes.get(10) == Some(&b'T')
        && bytes.get(13) == Some(&b':')
        && bytes.get(16) == Some(&b':')
        && bytes.get(19) == Some(&b'.')
}

/// Asserts status, the frozen JSON content type, and the canonical body.
///
/// Comparing serialized values keeps object key order in the comparison, since
/// the workspace enables `serde_json/preserve_order`; Rust and Node both expose
/// the TS field order as part of the contract.
fn assert_json(response: &HttpResponse, status: u16, expected: &Value) {
    assert_eq!(
        response.status, status,
        "unexpected status for body {:?}",
        response.body
    );
    assert_eq!(
        response.header("content-type"),
        Some(JSON_CONTENT_TYPE),
        "unexpected content type for body {:?}",
        response.body
    );
    let mut actual: Value = serde_json::from_str(&response.body)
        .unwrap_or_else(|error| panic!("response is not JSON ({error}): {:?}", response.body));
    normalize_timestamps(&mut actual);
    assert_eq!(
        serde_json::to_string(&actual).expect("serialize the response"),
        serde_json::to_string(expected).expect("serialize the expectation"),
        "body mismatch; raw response: {}",
        response.body
    );
}

fn route_not_found() -> Value {
    json!({"error": {"code": "not_found", "message": "route not found"}})
}

fn not_authenticated(message: &str) -> Value {
    json!({"error": {"code": "not_authenticated", "message": message}})
}

#[tokio::test]
async fn me_reports_humans_agents_and_authentication_required() {
    let (db, agent_token) = seeded_db("http_reads_me").await;
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent = bearer(&agent_token);
    let cookie = format!("curved_session={SESSION_COOKIE}");

    // App.ts:463-468 returns the resolved actor; auth.ts:133-143 maps the UI
    // token to the human identity and an agent token to its database name.
    assert_json(
        &server.call("GET", "/api/me", Some(&human), None),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );
    assert_json(
        &server.call("GET", "/api/me", Some(&agent), None),
        200,
        &json!({"actor": {"type": "agent", "name": "alice"}}),
    );
    // A stored session row authenticates the cookie lane (auth.ts:92-114).
    assert_json(
        &server.call("GET", "/api/me", None, Some(&cookie)),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );
    // No credentials is the exact 401 envelope from errors.ts:6-12,28-31.
    assert_json(
        &server.call("GET", "/api/me", None, None),
        401,
        &not_authenticated("authentication required"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn invalid_bearer_is_authoritative_over_a_session_cookie() {
    let (db, _agent_token) = seeded_db("http_reads_bearer").await;
    let server = Server::start(&db);
    let cookie = format!("curved_session={SESSION_COOKIE}");
    let unknown = bearer("not-a-real-token");

    // The cookie alone authenticates, so the next case proves the bearer is
    // what rejects the request rather than a missing session.
    assert_json(
        &server.call("GET", "/api/me", None, Some(&cookie)),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );
    // auth.ts:131-149 treats a present Authorization header as authoritative:
    // an unknown token never falls back to the valid cookie.
    assert_json(
        &server.call("GET", "/api/me", Some(&unknown), Some(&cookie)),
        401,
        &not_authenticated("agent token is not valid"),
    );
    // A syntactically malformed bearer is rejected before any lookup
    // (auth.ts:134-137).
    assert_json(
        &server.call("GET", "/api/me", Some("Basic abc"), Some(&cookie)),
        401,
        &not_authenticated("invalid bearer credentials"),
    );
    // Obs-text header bytes are still a present Authorization header. Node
    // hands the bytes to JavaScript as latin-1, so the value stays a bearer and
    // its unknown token fails at the agent lookup; the valid cookie must not
    // rescue the request (auth.ts:131-149). The raw socket carries the UTF-8
    // bytes of `café` in the header value.
    assert_json(
        &server.call("GET", "/api/me", Some("Bearer café"), Some(&cookie)),
        401,
        &not_authenticated("agent token is not valid"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn detail_routes_authenticate_before_the_method_switch() {
    let db = fresh_db("http_reads_detail_patch").await;
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // app.ts:550-553 (project detail) and app.ts:628-633 (issue detail) resolve
    // the identity before the method switch, so a PATCH without credentials is
    // a 401 rather than a route 404.
    for path in ["/api/projects/TAC", "/api/issues/TAC-1"] {
        assert_json(
            &server.call("PATCH", path, None, None),
            401,
            &not_authenticated("authentication required"),
        );
        // With a valid human bearer the same PATCH is the constant route 404;
        // a 405 with Allow would mean the method was checked first.
        let response = server.call("PATCH", path, Some(&human), None);
        assert!(
            response.header("allow").is_none(),
            "PATCH {path} carried an Allow header"
        );
        assert_json(&response, 404, &route_not_found());
    }

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn unknown_routes_and_method_mismatches_answer_404_before_auth() {
    let db = fresh_db("http_reads_404").await;
    let server = Server::start(&db);

    // App.ts:781-784 dispatches by resource and falls through to the constant
    // route 404 (errors.ts:28-30) without resolving an actor.
    for path in [
        "/api/nope",
        "/api/projects/x/extra",
        "/api/issues/TAC-1/bogus",
    ] {
        assert_json(
            &server.call("GET", path, None, None),
            404,
            &route_not_found(),
        );
    }

    // Method mismatches are route 404s, never 405 (app.ts:463-466 for me,
    // app.ts:757-759 for ready, app.ts:471-496 for projects).
    for (method, path) in [
        ("POST", "/api/me"),
        ("POST", "/api/ready"),
        ("PUT", "/api/projects"),
    ] {
        let response = server.call(method, path, None, None);
        assert!(
            response.header("allow").is_none(),
            "{method} {path} carried an Allow header"
        );
        assert_json(&response, 404, &route_not_found());
    }

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn trailing_segments_follow_the_node_routes() {
    let db = fresh_db("http_reads_trailing").await;
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // `/api/me/` has a defined key segment, so app.ts:464 returns the route
    // 404 before authentication.
    assert_json(
        &server.call("GET", "/api/me/", None, None),
        404,
        &route_not_found(),
    );
    assert_json(
        &server.call("GET", "/api/me/", Some(&human), None),
        404,
        &route_not_found(),
    );

    // `/api/projects/` enters the key branch (app.ts:472), authenticates first
    // (app.ts:550-553), then looks up the empty key; projects.ts:77-86 turns
    // that miss into `project "" not found`.
    assert_json(
        &server.call("GET", "/api/projects/", None, None),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &server.call("GET", "/api/projects/", Some(&human), None),
        404,
        &json!({"error": {"code": "not_found", "message": "project \"\" not found"}}),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn read_routes_return_the_node_payload_contract() {
    let (db, agent_token) = seeded_db("http_reads_contract").await;
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent = bearer(&agent_token);

    let del = project_json(
        2,
        "DEL",
        "Delete me",
        1,
        false,
        progress(0, 0, 0, 0, 0, 0, 0),
    );
    let tac = project_json(
        1,
        "TAC",
        "Tactics",
        10,
        false,
        progress(8, 2, 3, 2, 1, 0, 2),
    );
    let arc = project_json(3, "ARC", "Archived", 1, true, progress(0, 0, 0, 0, 0, 0, 0));

    // projects.list.*: key order, archived exclusion, and the progress block
    // minus the spec issue (repositories/projects.ts:16-26,143-151).
    assert_json(
        &server.call("GET", "/api/projects", Some(&human), None),
        200,
        &json!({"projects": [del.clone(), tac.clone()]}),
    );
    assert_json(
        &server.call(
            "GET",
            "/api/projects?includeArchived=true",
            Some(&human),
            None,
        ),
        200,
        &json!({"projects": [arc.clone(), del.clone(), tac.clone()]}),
    );
    assert_json(
        &server.call("GET", "/api/projects", None, None),
        401,
        &not_authenticated("authentication required"),
    );

    // projects.get.*: the project envelope, including the empty-key miss.
    assert_json(
        &server.call("GET", "/api/projects/TAC", Some(&human), None),
        200,
        &json!({"project": tac.clone()}),
    );
    assert_json(
        &server.call("GET", "/api/projects/NOPE", Some(&human), None),
        404,
        &json!({"error": {"code": "not_found", "message": "project \"NOPE\" not found"}}),
    );

    // features.list.*: number order, allowedTransitions, and the status filter
    // (features.ts:89-112, repositories/features.ts:102).
    let planned = feature_json(1, 1, "Ship it", "planned", &["in_progress"]);
    let in_progress = feature_json(2, 2, "Polish", "in_progress", &["planned", "done"]);
    let done = feature_json(3, 3, "Pause", "done", &["in_progress"]);
    assert_json(
        &server.call("GET", "/api/projects/TAC/features", Some(&human), None),
        200,
        &json!({"features": [planned.clone(), in_progress.clone(), done.clone()]}),
    );
    assert_json(
        &server.call(
            "GET",
            "/api/projects/TAC/features?status=planned",
            Some(&human),
            None,
        ),
        200,
        &json!({"features": [planned.clone()]}),
    );
    assert_json(
        &server.call(
            "GET",
            "/api/projects/TAC/features?status=done",
            Some(&human),
            None,
        ),
        200,
        &json!({"features": [done.clone()]}),
    );
    assert_json(
        &server.call("GET", "/api/projects/NOPE/features", Some(&human), None),
        404,
        &json!({"error": {"code": "not_found", "message": "project \"NOPE\" not found"}}),
    );

    // issues.list.*: project-key then number order, per-viewer transitions,
    // nullable fields, and filters (issues.ts:133-183,
    // repositories/issues.ts:192-203).
    let tac_1_human = issue_json(
        1,
        "TAC-1",
        1,
        "Blocked work",
        "",
        "todo",
        false,
        &["backlog", "in_progress"],
        1,
        None,
        None,
        None,
    );
    let tac_1_agent = issue_json(
        1,
        "TAC-1",
        1,
        "Blocked work",
        "",
        "todo",
        false,
        &["in_progress"],
        1,
        None,
        None,
        None,
    );
    let tac_2_human = with_meta(
        issue_json(
            2,
            "TAC-2",
            2,
            "First issue",
            "A first issue",
            "backlog",
            false,
            &["todo"],
            2,
            None,
            None,
            None,
        ),
        &[],
        &["TAC-5"],
        &[],
    );
    let tac_2_agent = with_meta(
        issue_json(
            2,
            "TAC-2",
            2,
            "First issue",
            "A first issue",
            "backlog",
            false,
            &[],
            2,
            None,
            None,
            None,
        ),
        &[],
        &["TAC-5"],
        &[],
    );
    let tac_3 = issue_json(
        3,
        "TAC-3",
        3,
        "Active work",
        "",
        "in_progress",
        false,
        &["todo", "in_review"],
        2,
        None,
        None,
        Some("alice"),
    );
    let tac_4_human = with_meta(
        issue_json(
            4,
            "TAC-4",
            4,
            "Finished work",
            "",
            "done",
            false,
            &["todo"],
            3,
            None,
            None,
            None,
        ),
        &[],
        &["TAC-5"],
        &[],
    );
    let tac_4_agent = with_meta(
        issue_json(
            4,
            "TAC-4",
            4,
            "Finished work",
            "",
            "done",
            false,
            &[],
            3,
            None,
            None,
            None,
        ),
        &[],
        &["TAC-5"],
        &[],
    );
    // TAC-5 carries the label and relation fixture: names sort ascending, both
    // relation directions sort by issue key (issue-meta.ts:33-63).
    let tac_5_human = with_meta(
        issue_json(
            5,
            "TAC-5",
            5,
            "Spec work",
            "",
            "todo",
            true,
            &["in_progress"],
            3,
            None,
            None,
            None,
        ),
        &["api", "docs", "ui"],
        &["TAC-7", "TAC-8"],
        &["TAC-2", "TAC-4"],
    );
    let tac_5_agent = with_meta(
        issue_json(
            5,
            "TAC-5",
            5,
            "Spec work",
            "",
            "todo",
            true,
            &[],
            3,
            None,
            None,
            None,
        ),
        &["api", "docs", "ui"],
        &["TAC-7", "TAC-8"],
        &["TAC-2", "TAC-4"],
    );
    let tac_6_human = issue_json(
        6,
        "TAC-6",
        6,
        "Spec child",
        "",
        "todo",
        false,
        &["backlog", "in_progress"],
        3,
        Some(5),
        Some("TAC-5"),
        None,
    );
    let tac_6_agent = issue_json(
        6,
        "TAC-6",
        6,
        "Spec child",
        "",
        "todo",
        false,
        &["in_progress"],
        3,
        Some(5),
        Some("TAC-5"),
        None,
    );
    let tac_7_human = with_meta(
        issue_json(
            7,
            "TAC-7",
            7,
            "Waiting work",
            "",
            "backlog",
            false,
            &["todo"],
            4,
            None,
            None,
            None,
        ),
        &[],
        &[],
        &["TAC-5"],
    );
    let tac_7_agent = with_meta(
        issue_json(
            7,
            "TAC-7",
            7,
            "Waiting work",
            "",
            "backlog",
            false,
            &[],
            4,
            None,
            None,
            None,
        ),
        &[],
        &[],
        &["TAC-5"],
    );
    let tac_8_human = with_meta(
        issue_json(
            8,
            "TAC-8",
            8,
            "Blocked done",
            "",
            "done",
            false,
            &["todo"],
            4,
            None,
            None,
            None,
        ),
        &[],
        &[],
        &["TAC-5"],
    );
    let tac_8_agent = with_meta(
        issue_json(
            8,
            "TAC-8",
            8,
            "Blocked done",
            "",
            "done",
            false,
            &[],
            4,
            None,
            None,
            None,
        ),
        &[],
        &[],
        &["TAC-5"],
    );
    let tac_9_human = issue_json(
        9,
        "TAC-9",
        9,
        "Spec sibling",
        "",
        "backlog",
        false,
        &["todo"],
        4,
        Some(5),
        Some("TAC-5"),
        None,
    );
    let tac_9_agent = issue_json(
        9,
        "TAC-9",
        9,
        "Spec sibling",
        "",
        "backlog",
        false,
        &[],
        4,
        Some(5),
        Some("TAC-5"),
        None,
    );

    let human_issues = vec![
        tac_1_human.clone(),
        tac_2_human.clone(),
        tac_3.clone(),
        tac_4_human.clone(),
        tac_5_human.clone(),
        tac_6_human.clone(),
        tac_7_human.clone(),
        tac_8_human.clone(),
        tac_9_human.clone(),
    ];
    assert_json(
        &server.call("GET", "/api/issues", Some(&human), None),
        200,
        &json!({"issues": human_issues.clone()}),
    );
    assert_json(
        &server.call("GET", "/api/issues?project=TAC", Some(&human), None),
        200,
        &json!({"issues": human_issues}),
    );
    assert_json(
        &server.call("GET", "/api/issues?status=in_progress", Some(&human), None),
        200,
        &json!({"issues": [tac_3.clone()]}),
    );
    assert_json(
        &server.call("GET", "/api/issues?status=done", Some(&human), None),
        200,
        &json!({"issues": [tac_4_human.clone(), tac_8_human.clone()]}),
    );
    assert_json(
        &server.call("GET", "/api/issues?project=DEL", Some(&human), None),
        200,
        &json!({"issues": []}),
    );
    assert_json(
        &server.call("GET", "/api/issues?project=bad", Some(&human), None),
        400,
        &json!({"error": {
            "code": "validation",
            "message": "project key \"bad\" must match ^[A-Z][A-Z0-9]{1,9}$"
        }}),
    );
    assert_json(
        &server.call("GET", "/api/issues?project=ZZZ", Some(&human), None),
        404,
        &json!({"error": {"code": "not_found", "message": "project \"ZZZ\" not found"}}),
    );

    let agent_issues = vec![
        tac_1_agent.clone(),
        tac_2_agent.clone(),
        tac_3.clone(),
        tac_4_agent.clone(),
        tac_5_agent.clone(),
        tac_6_agent.clone(),
        tac_7_agent.clone(),
        tac_8_agent.clone(),
        tac_9_agent.clone(),
    ];
    assert_json(
        &server.call("GET", "/api/issues", Some(&agent), None),
        200,
        &json!({"issues": agent_issues}),
    );

    // issues.get.*: canonical padding, events, and children
    // (issues.ts:365-390).
    assert_json(
        &server.call("GET", "/api/issues/TAC-0004", Some(&human), None),
        200,
        &json!({
            "issue": tac_4_human.clone(),
            "events": [event_json(4, 4, "created", "human", None, Some("done"), None)],
            "children": []
        }),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-5", Some(&human), None),
        200,
        &json!({
            "issue": tac_5_human.clone(),
            // Events are id-ascending even though id 8 was inserted first.
            "events": [
                event_json(5, 5, "created", "human", None, Some("todo"), None),
                event_json(7, 5, "comment", "human", None, None, Some("first note")),
                event_json(8, 5, "comment", "human", None, None, Some("second note"))
            ],
            // Children are number-ascending even though TAC-9 was inserted
            // before TAC-6.
            "children": [
                {"key": "TAC-6", "title": "Spec child", "status": "todo"},
                {"key": "TAC-9", "title": "Spec sibling", "status": "backlog"}
            ]
        }),
    );
    assert_json(
        &server.call("GET", "/api/issues/NOPE-1", Some(&human), None),
        404,
        &json!({"error": {"code": "not_found", "message": "issue \"NOPE-1\" not found"}}),
    );

    // ready.*: specs are excluded, ordering is priority then number, and the
    // agent sees its active claim as busy (queue.ts:75-112,
    // repositories/issues.ts:253-270).
    assert_json(
        &server.call("GET", "/api/ready", Some(&human), None),
        200,
        &json!({"ready": [tac_1_human.clone(), tac_6_human.clone()], "busy": []}),
    );
    assert_json(
        &server.call("GET", "/api/ready", Some(&agent), None),
        200,
        &json!({"ready": [tac_1_agent.clone(), tac_6_agent.clone()], "busy": ["TAC-3"]}),
    );
    assert_json(
        &server.call("GET", "/api/ready?project=TAC", Some(&human), None),
        200,
        &json!({"ready": [tac_1_human, tac_6_human], "busy": []}),
    );

    // passkeys.available is unauthenticated, reports both counts, and is never
    // cached (app.ts:417-425, passkeys.ts:60-69).
    let available = server.call("GET", "/api/passkeys/available", None, None);
    assert_eq!(
        available.header("cache-control"),
        Some("no-store"),
        "passkeys available must not be cached"
    );
    assert_json(
        &available,
        200,
        &json!({"available": true, "otherDomain": 1}),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

/// Replaces the empty metadata arrays of an expected issue while keeping the
/// wire key order established by [`issue_json`].
fn with_meta(mut issue: Value, labels: &[&str], blocks: &[&str], blocked_by: &[&str]) -> Value {
    issue["labels"] = json!(labels);
    issue["relations"] = json!({"blocks": blocks, "blockedBy": blocked_by});
    issue
}

#[allow(clippy::too_many_arguments)]
fn issue_json(
    id: i32,
    key: &str,
    number: i32,
    title: &str,
    description: &str,
    status: &str,
    is_spec: bool,
    transitions: &[&str],
    priority: i32,
    parent_id: Option<i32>,
    parent_key: Option<&str>,
    claimed_by: Option<&str>,
) -> Value {
    json!({
        "id": id,
        "key": key,
        "projectId": 1,
        "projectKey": "TAC",
        "number": number,
        "title": title,
        "description": description,
        "status": status,
        "isSpec": is_spec,
        "allowedTransitions": transitions,
        "priority": priority,
        "parentId": parent_id,
        "parentKey": parent_key,
        "blockedReason": null,
        "claimedBy": claimed_by,
        "labels": [],
        "relations": {"blocks": [], "blockedBy": []},
        "createdAt": "<timestamp>",
        "updatedAt": "<timestamp>"
    })
}

#[allow(clippy::too_many_arguments)]
fn project_json(
    id: i32,
    key: &str,
    name: &str,
    next_number: i32,
    archived: bool,
    progress: Value,
) -> Value {
    let archived_at = if archived {
        Value::String("<timestamp>".to_owned())
    } else {
        Value::Null
    };
    json!({
        "id": id,
        "key": key,
        "name": name,
        "summary": "",
        "description": "",
        "status": "planned",
        "priority": null,
        "startDate": null,
        "targetDate": null,
        "archivedAt": archived_at,
        "nextNumber": next_number,
        "createdAt": "<timestamp>",
        "updatedAt": "<timestamp>",
        "progress": progress
    })
}

#[allow(clippy::too_many_arguments)]
fn progress(
    total: i64,
    done_total: i64,
    backlog: i64,
    todo: i64,
    in_progress: i64,
    in_review: i64,
    done: i64,
) -> Value {
    json!({
        "total": total,
        "done": done_total,
        "byStatus": {
            "backlog": backlog,
            "todo": todo,
            "in_progress": in_progress,
            "in_review": in_review,
            "done": done
        }
    })
}

fn feature_json(id: i32, number: i32, title: &str, status: &str, transitions: &[&str]) -> Value {
    json!({
        "id": id,
        "projectId": 1,
        "projectKey": "TAC",
        "number": number,
        "title": title,
        "description": "",
        "status": status,
        "allowedTransitions": transitions,
        "createdAt": "<timestamp>",
        "updatedAt": "<timestamp>"
    })
}

#[allow(clippy::too_many_arguments)]
fn event_json(
    id: i64,
    issue_id: i32,
    kind: &str,
    actor_type: &str,
    from_status: Option<&str>,
    to_status: Option<&str>,
    body: Option<&str>,
) -> Value {
    json!({
        "id": id,
        "issueId": issue_id,
        "kind": kind,
        "actorType": actor_type,
        "fromStatus": from_status,
        "toStatus": to_status,
        "body": body,
        "createdAt": "<timestamp>"
    })
}
