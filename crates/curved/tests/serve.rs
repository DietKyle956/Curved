//! Binary-level contract for `curved serve` and its healthcheck.
//!
//! Every child runs with a cleared environment from a directory without a
//! `.env`, so the test's explicit `DATABASE_URL`, `PORT`, and token are the
//! only configuration in play. The lifecycle case drives a throwaway migrated
//! database, waits for the frozen listening line, proves the 404 fallback and
//! the optional request log, runs the healthcheck while the server is up and
//! after it stops, and sends SIGTERM to prove a clean exit 0.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TOKEN: &str = "serve-test-token";

fn curved() -> Command {
    Command::new(env!("CARGO_BIN_EXE_curved"))
}

/// A working directory without a `.env`, so `dotenvy` cannot pick up the
/// repository's development file inside the child process.
fn empty_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "curved-serve-{label}-{}-{nanos}",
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

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("process output is UTF-8")
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().expect("process exited normally")
}

#[test]
fn serve_requires_a_ui_token_before_touching_the_database() {
    let dir = empty_dir("missing-token");
    let output = curved()
        .arg("serve")
        .current_dir(&dir)
        .env_clear()
        // Malformed on purpose: the token guard must win before the pool is
        // even configured, so a connection error cannot mask it.
        .env("DATABASE_URL", "not-a-postgres-url")
        .env("PORT", free_port().to_string())
        .env("CURVED_UI_TOKEN", "")
        .output()
        .expect("run curved serve without a token");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty(), "serve produced stdout");
    assert_eq!(
        text(&output.stderr),
        "CURVED_UI_TOKEN is required to start the HTTP server\n"
    );
}

#[test]
fn serve_rejects_an_invalid_port() {
    let dir = empty_dir("invalid-port");
    for raw in ["not-a-port", "0", "70000"] {
        let output = curved()
            .arg("serve")
            .current_dir(&dir)
            .env_clear()
            .env("DATABASE_URL", "postgres://127.0.0.1:1/unreachable")
            .env("CURVED_UI_TOKEN", TOKEN)
            .env("PORT", raw)
            .output()
            .expect("run curved serve with an invalid port");

        assert_eq!(exit_code(&output), 1, "curved serve PORT={raw}");
        assert!(output.stdout.is_empty(), "serve produced stdout");
        assert_eq!(
            text(&output.stderr),
            format!("PORT must be an integer between 1 and 65535, got \"{raw}\"\n"),
            "curved serve PORT={raw} stderr"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn healthcheck_rejects_an_invalid_port_without_a_token() {
    let dir = empty_dir("healthcheck-port");
    let output = curved()
        .arg("healthcheck")
        .current_dir(&dir)
        .env_clear()
        .env("DATABASE_URL", "postgres://127.0.0.1:1/unreachable")
        .env("PORT", "nope")
        .output()
        .expect("run curved healthcheck with an invalid port");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty(), "healthcheck produced stdout");
    assert_eq!(
        text(&output.stderr),
        "curved healthcheck: PORT must be an integer between 1 and 65535, got \"nope\"\n"
    );
}

#[tokio::test]
async fn serve_listens_answers_404_and_shuts_down_cleanly() {
    let db = curved_testing::TestDb::create("serve_lifecycle")
        .await
        .expect("create test database");
    let dir = empty_dir("lifecycle");
    let port = free_port();

    let mut child = curved()
        .arg("serve")
        .current_dir(&dir)
        .env_clear()
        .env("DATABASE_URL", db.url())
        .env("PORT", port.to_string())
        .env("CURVED_UI_TOKEN", TOKEN)
        .env("CURVED_REQUEST_LOG", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn curved serve");

    let lines = LineReader::new(child.stdout.take().expect("serve stdout pipe"));
    assert_eq!(
        lines.next_line(),
        format!("curved listening on http://127.0.0.1:{port}\n")
    );

    let response = get(port, "/api/probe?query=1");
    assert!(
        response.starts_with("HTTP/1.1 404"),
        "unexpected response: {response:?}"
    );
    assert_eq!(lines.next_line(), "GET /api/probe 404\n");

    let healthy = curved()
        .arg("healthcheck")
        .current_dir(&dir)
        .env_clear()
        .env("DATABASE_URL", db.url())
        .env("PORT", port.to_string())
        .output()
        .expect("run curved healthcheck while serving");
    assert_eq!(
        exit_code(&healthy),
        0,
        "healthcheck stderr: {}",
        text(&healthy.stderr)
    );
    assert!(healthy.stdout.is_empty(), "healthcheck produced stdout");

    let status = terminate(&mut child);
    assert_eq!(status.code(), Some(0), "serve did not exit 0 on SIGTERM");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("serve stderr pipe")
        .read_to_string(&mut stderr)
        .expect("read serve stderr");
    assert_eq!(stderr, "", "serve wrote to stderr");

    let unhealthy = curved()
        .arg("healthcheck")
        .current_dir(&dir)
        .env_clear()
        .env("DATABASE_URL", db.url())
        .env("PORT", port.to_string())
        .output()
        .expect("run curved healthcheck after shutdown");
    assert_eq!(exit_code(&unhealthy), 1, "healthcheck after shutdown");
    assert!(unhealthy.stdout.is_empty(), "healthcheck produced stdout");
    assert!(
        text(&unhealthy.stderr).starts_with("curved healthcheck: "),
        "missing healthcheck diagnostic: {:?}",
        text(&unhealthy.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
    db.drop().await.expect("drop test database");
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

/// Issues one direct `GET` and reads the response until the server closes.
fn get(port: u16, path: &str) -> String {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .expect("connect to the server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .expect("send the request");

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .expect("read the response");
    response
}

/// Sends SIGTERM and waits up to ten seconds for the child to exit.
fn terminate(child: &mut Child) -> ExitStatus {
    let pid = child.id().to_string();
    let sent = Command::new("kill")
        .args(["-TERM", pid.as_str()])
        .status()
        .expect("run kill");
    assert!(sent.success(), "kill -TERM {pid} failed");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().expect("poll the server") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("serve did not exit within 10 seconds of SIGTERM");
        }
        thread::sleep(Duration::from_millis(20));
    }
}
