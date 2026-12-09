//! Shared harness for the binary-level HTTP contract tests.
//!
//! Each integration-test crate links this module separately and uses a
//! different subset of it, so unused items are expected.

#![allow(dead_code)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use curved_testing::TestDb;
use serde_json::{Value, json};

pub const UI_TOKEN: &str = "http-reads-ui-token";
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";

pub fn curved() -> Command {
    Command::new(env!("CARGO_BIN_EXE_curved"))
}

pub fn empty_dir(label: &str) -> PathBuf {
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

pub fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a free port");
    let port = listener
        .local_addr()
        .expect("free port local address")
        .port();
    drop(listener);
    port
}

pub fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

pub async fn fresh_db(label: &str) -> TestDb {
    TestDb::create(label).await.expect("create test database")
}

/// Settings a test can vary when starting the server.
pub struct ServerOptions {
    pub ui_token: String,
    pub cookie_secure: Option<String>,
    pub webhook_secret: Option<String>,
    /// Directory the SPA is served from; `CURVED_WEB_DIST` when set.
    pub web_dist: Option<PathBuf>,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            ui_token: UI_TOKEN.to_owned(),
            cookie_secure: None,
            webhook_secret: None,
            web_dist: None,
        }
    }
}

/// One running `curved serve` child on an ephemeral loopback port.
pub struct Server {
    child: Child,
    port: u16,
    dir: PathBuf,
    _lines: LineReader,
}

impl Server {
    pub fn start(db: &TestDb) -> Self {
        Self::start_with(db, ServerOptions::default())
    }

    pub fn start_with(db: &TestDb, options: ServerOptions) -> Self {
        let dir = empty_dir("serve");
        let port = free_port();
        let mut command = curved();
        command
            .arg("serve")
            .current_dir(&dir)
            .env_clear()
            .env("DATABASE_URL", db.url())
            .env("PORT", port.to_string())
            .env("CURVED_UI_TOKEN", &options.ui_token)
            .env("CURVED_WEBAUTHN_RP_ID", "localhost")
            .env("CURVED_WEBAUTHN_ORIGINS", "http://localhost:4747")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(value) = &options.cookie_secure {
            command.env("COOKIE_SECURE", value);
        }
        if let Some(value) = &options.webhook_secret {
            command.env("GITHUB_WEBHOOK_SECRET", value);
        }
        if let Some(value) = &options.web_dist {
            command.env("CURVED_WEB_DIST", value);
        }
        let mut child = command.spawn().expect("spawn curved serve");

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
    pub fn call(
        &self,
        method: &str,
        path: &str,
        authorization: Option<&str>,
        cookie: Option<&str>,
    ) -> HttpResponse {
        let mut headers = Vec::new();
        if let Some(value) = authorization {
            headers.push(("Authorization", value));
        }
        if let Some(value) = cookie {
            headers.push(("Cookie", value));
        }
        self.request(method, path, &headers, None)
    }

    /// The loopback port the child is listening on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Issues one request with explicit headers and an optional body.
    ///
    /// A `Content-Length` is added only when a body is supplied and the caller
    /// declared neither a length nor a `Transfer-Encoding`, so a test may
    /// declare an arbitrary length, frame its own chunks, or send no body.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> HttpResponse {
        request_at(self.port, method, path, headers, body)
    }

    /// Sends `SIGTERM` to the child, the signal a deployment stop delivers.
    pub fn terminate(&self) {
        let status = Command::new("kill")
            .arg("-TERM")
            .arg(self.child.id().to_string())
            .status()
            .expect("run kill");
        assert!(status.success(), "kill -TERM failed: {status}");
    }

    /// Waits up to `timeout` for the child to exit; `None` if it is still
    /// running.
    pub fn wait_for_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait().expect("poll the serve child") {
                Some(status) => return Some(status),
                None if Instant::now() >= deadline => return None,
                None => thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

/// Issues one request against a server known only by its port.
///
/// [`Server`] is not `Sync` (it owns the child and the stdout reader), so a
/// test that fires requests from several threads captures [`Server::port`]
/// and calls this function instead of [`Server::request`].
pub fn request_at(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> HttpResponse {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .expect("connect to the server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");

    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    let mut has_content_length = false;
    let mut has_transfer_encoding = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            has_transfer_encoding = true;
        }
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        if !has_content_length && !has_transfer_encoding {
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .expect("send the request head");
        stream.write_all(body).expect("send the request body");
    } else {
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .expect("send the request");
    }

    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).expect("read the response");
    parse_response(bytes)
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Reads the child's stdout one line at a time without blocking the test.
pub struct LineReader {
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

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }
}

pub fn parse_response(bytes: Vec<u8>) -> HttpResponse {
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

pub fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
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

pub fn normalize_timestamps(value: &mut Value) {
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

pub fn is_iso_timestamp(text: &str) -> bool {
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
pub fn assert_json(response: &HttpResponse, status: u16, expected: &Value) {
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

pub fn route_not_found() -> Value {
    json!({"error": {"code": "not_found", "message": "route not found"}})
}

pub fn not_authenticated(message: &str) -> Value {
    json!({"error": {"code": "not_authenticated", "message": message}})
}

pub fn forbidden(message: &str) -> Value {
    json!({"error": {"code": "forbidden_transition", "message": message}})
}

pub fn validation(message: &str) -> Value {
    json!({"error": {"code": "validation", "message": message}})
}

pub fn not_found(message: &str) -> Value {
    json!({"error": {"code": "not_found", "message": message}})
}

/// Sends one JSON request; the body (and content type) is omitted when absent.
pub fn send(
    server: &Server,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    body: Option<&str>,
) -> HttpResponse {
    let mut headers = Vec::new();
    if let Some(value) = authorization {
        headers.push(("Authorization", value));
    }
    if body.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    server.request(method, path, &headers, body.map(str::as_bytes))
}

pub fn human_call(server: &Server, method: &str, path: &str, body: &str) -> HttpResponse {
    let authorization = bearer(UI_TOKEN);
    send(server, method, path, Some(&authorization), Some(body))
}

pub fn agent_call(
    server: &Server,
    token: &str,
    method: &str,
    path: &str,
    body: &str,
) -> HttpResponse {
    let authorization = bearer(token);
    send(server, method, path, Some(&authorization), Some(body))
}

/// [`agent_call`] for a server known only by its port, so several threads can
/// act as agents at once without sharing the non-`Sync` [`Server`].
pub fn agent_request_at(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: &str,
) -> HttpResponse {
    let authorization = bearer(token);
    request_at(
        port,
        method,
        path,
        &[
            ("Authorization", authorization.as_str()),
            ("Content-Type", "application/json"),
        ],
        Some(body.as_bytes()),
    )
}
