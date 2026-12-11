//! Binary-level contract for `GET /api/events`.
//!
//! Each case starts the real `curved serve` binary against a freshly migrated
//! throwaway database and speaks HTTP/1.1 over a raw loopback socket, so the
//! assertions pin what Caddy and the SPA see: the 401 envelope for a missing or
//! bearer-only credential, the constant route 404 for any other shape, the
//! three exact SSE headers with no `content-length`, and the frame bytes for
//! `ready` and `issues_changed`. The stream is chunked, so the client decodes
//! chunk framing before comparing frames.

mod http_support;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use curved_testing::TestDb;
use http_support::*;
use serde_json::{Value, json};

/// A raw HTTP/1.1 event-stream client with incremental chunk decoding.
struct SseClient {
    reader: BufReader<TcpStream>,
    payload: Vec<u8>,
    ended: bool,
}

impl SseClient {
    /// Sends the stream request and parses the status line and headers.
    fn open(port: u16, cookie: &str) -> (u16, Vec<(String, String)>, Self) {
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
            .expect("connect to the server");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let request = format!(
            "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .expect("send the stream request");

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).expect("status line");
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .expect("a numeric status line");

        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("header line");
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').expect("a header line");
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }

        (
            status,
            headers,
            Self {
                reader,
                payload: Vec::new(),
                ended: false,
            },
        )
    }

    /// Reads one transfer-encoding chunk; `None` at the terminating chunk.
    fn read_chunk(&mut self) -> Option<Vec<u8>> {
        let mut size_line = String::new();
        let read = self
            .reader
            .read_line(&mut size_line)
            .expect("chunk size line");
        if read == 0 {
            return None;
        }
        let size_text = size_line.trim_end_matches(['\r', '\n']);
        let size_text = size_text.split(';').next().unwrap_or(size_text);
        let size = usize::from_str_radix(size_text.trim(), 16).expect("a hexadecimal chunk size");
        if size == 0 {
            // Consume trailers, at minimum the blank line.
            loop {
                let mut line = String::new();
                let read = self.reader.read_line(&mut line).expect("chunk trailer");
                if read == 0 || line == "\r\n" {
                    break;
                }
            }
            return None;
        }
        let mut body = vec![0u8; size];
        self.reader.read_exact(&mut body).expect("chunk body");
        let mut terminator = [0u8; 2];
        self.reader
            .read_exact(&mut terminator)
            .expect("chunk terminator");
        Some(body)
    }

    /// The next complete `\n\n`-terminated frame.
    fn next_frame(&mut self) -> String {
        loop {
            if let Some(end) = self.payload.windows(2).position(|window| window == b"\n\n") {
                let frame: Vec<u8> = self.payload.drain(..end + 2).collect();
                return String::from_utf8(frame).expect("UTF-8 frame");
            }
            assert!(
                !self.ended,
                "the stream ended before a complete frame: {:?}",
                String::from_utf8_lossy(&self.payload)
            );
            match self.read_chunk() {
                Some(chunk) => self.payload.extend_from_slice(&chunk),
                None => self.ended = true,
            }
        }
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(header, _)| header == name)
        .map(|(_, value)| value.as_str())
}

fn login_cookie(server: &Server) -> String {
    let body = format!(r#"{{"token":"{UI_TOKEN}"}}"#);
    let login = send(server, "POST", "/api/session", None, Some(&body));
    assert_eq!(login.status, 200, "login failed: {}", login.body);
    let set_cookie = login
        .headers
        .iter()
        .find(|(name, _)| name == "set-cookie")
        .map(|(_, value)| value.clone())
        .expect("login sets a session cookie");
    set_cookie
        .split(';')
        .next()
        .expect("a cookie name/value pair")
        .to_owned()
}

#[tokio::test]
async fn events_auth_is_cookie_only_and_unknown_shapes_are_route_404() {
    let db = fresh_db("http_sse_auth").await;
    let server = Server::start(&db);

    // No credential at all.
    assert_json(
        &server.request("GET", "/api/events", &[], None),
        401,
        &not_authenticated("authentication required"),
    );

    // A valid UI bearer is ignored by this route: the same 401 body as absent
    // credentials.
    let bearer = bearer(UI_TOKEN);
    assert_json(
        &server.request("GET", "/api/events", &[("Authorization", &bearer)], None),
        401,
        &not_authenticated("authentication required"),
    );

    // A key or a non-GET method is the constant route 404 before the cookie
    // check, so it is 404 even without credentials.
    assert_json(
        &server.request("POST", "/api/events", &[], None),
        404,
        &route_not_found(),
    );
    assert_json(
        &server.request("GET", "/api/events/", &[], None),
        404,
        &route_not_found(),
    );
}

#[tokio::test]
async fn the_stream_sends_ready_then_the_changed_project_id() {
    let db: TestDb = fresh_db("http_sse_stream").await;
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let cookie = login_cookie(&server);

    let project = human_call(
        &server,
        "POST",
        "/api/projects",
        r#"{"key":"TAC","name":"Tactics"}"#,
    );
    assert_eq!(
        project.status, 201,
        "project create failed: {}",
        project.body
    );
    let project: Value = serde_json::from_str(&project.body).expect("project JSON");
    let project_id = project["project"]["id"]
        .as_i64()
        .expect("numeric project id");

    let issue = human_call(
        &server,
        "POST",
        "/api/issues",
        r#"{"project":"TAC","title":"Live"}"#,
    );
    assert_eq!(issue.status, 201, "issue create failed: {}", issue.body);

    let (status, headers, mut stream) = SseClient::open(server.port(), &cookie);
    assert_eq!(status, 200, "the stream response is 200: {headers:?}");
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/event-stream; charset=utf-8")
    );
    assert_eq!(
        header(&headers, "cache-control"),
        Some("no-cache, no-transform")
    );
    assert_eq!(header(&headers, "x-accel-buffering"), Some("no"));
    assert!(
        header(&headers, "content-length").is_none(),
        "an event stream never carries a content-length: {headers:?}"
    );

    // Subscribing happens before `ready`, so the first frame proves the LISTEN
    // client is registered and the notification below cannot race it.
    assert_eq!(stream.next_frame(), "event: ready\ndata: {}\n\n");

    let comment = human_call(
        &server,
        "POST",
        "/api/issues/TAC-1/comments",
        r#"{"body":"hello"}"#,
    );
    assert_eq!(comment.status, 201, "comment failed: {}", comment.body);

    assert_eq!(
        stream.next_frame(),
        format!("event: issues_changed\ndata: {project_id}\n\n")
    );

    // A client disconnect drops the response body; the server keeps serving.
    drop(stream);
    assert_json(
        &server.call("GET", "/api/me", Some(&human), None),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );
}

#[tokio::test]
async fn sigterm_ends_an_open_stream_and_exits_cleanly() {
    let db: TestDb = fresh_db("http_sse_shutdown").await;
    let mut server = Server::start(&db);
    let cookie = login_cookie(&server);

    let (status, _headers, mut stream) = SseClient::open(server.port(), &cookie);
    assert_eq!(status, 200);
    assert_eq!(stream.next_frame(), "event: ready\ndata: {}\n\n");

    // The composition root closes the hub first, which drops this stream's
    // subscriber sender; without that, the graceful drain would wait forever
    // on the open response and the child would never exit.
    server.terminate();

    let status = server
        .wait_for_exit(Duration::from_secs(5))
        .expect("the server exits within 5 seconds with a stream open");
    assert!(status.success(), "a clean shutdown exits 0: {status:?}");

    assert_eq!(
        stream.read_chunk(),
        None,
        "the stream closes instead of staying open"
    );
}
