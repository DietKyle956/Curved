//! End-to-end checks for the reserved subcommand contracts.
//!
//! Every test spawns the real binary with a cleared environment so inherited
//! `PORT`, tokens, or git settings cannot change the result. The healthcheck
//! cases run against a one-shot loopback listener built from std only.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const KNOWN_HMAC: &str =
    "sha256=88aab3ede8d3adf94d26ab90d3bafd4a2083070c3bcce9c014ee04a443847c0b\n";

fn curved() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_curved"));
    command.env_clear();
    command
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("process output is UTF-8")
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().expect("process exited normally")
}

fn is_version_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("0.1.0+") else {
        return false;
    };
    let Some(sha) = rest.strip_suffix('\n') else {
        return false;
    };
    if sha.is_empty() || sha.contains(['\n', '\r']) {
        return false;
    }
    if sha == "unknown" {
        return true;
    }
    if !(7..=40).contains(&sha.len()) {
        return false;
    }
    for byte in sha.bytes() {
        if !byte.is_ascii_hexdigit() || byte.is_ascii_uppercase() {
            return false;
        }
    }
    true
}

#[test]
fn version_prints_semver_and_git_sha() {
    let output = curved()
        .arg("version")
        .output()
        .expect("run curved version");

    assert_eq!(exit_code(&output), 0);
    assert!(
        is_version_line(text(&output.stdout)),
        "unexpected version output: {:?}",
        text(&output.stdout)
    );
    assert!(output.stderr.is_empty(), "version wrote to stderr");
}

#[test]
fn hmac_signs_the_message_from_stdin() {
    let mut child = curved()
        .arg("hmac")
        .env("GITHUB_WEBHOOK_SECRET", "secret")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn curved hmac");

    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"hello")
        .expect("write the message");

    let output = child.wait_with_output().expect("wait for curved hmac");
    assert_eq!(exit_code(&output), 0);
    assert_eq!(text(&output.stdout), KNOWN_HMAC);
    assert!(output.stderr.is_empty(), "hmac wrote to stderr");
}

#[test]
fn hmac_without_a_secret_fails_before_reading_stdin() {
    let output = curved().arg("hmac").output().expect("run curved hmac");

    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty(), "hmac produced stdout");
    assert_eq!(
        text(&output.stderr),
        "curved hmac: GITHUB_WEBHOOK_SECRET is not set\n"
    );
}

#[test]
fn hmac_rejects_arguments() {
    let output = curved()
        .args(["hmac", "extra"])
        .env("GITHUB_WEBHOOK_SECRET", "secret")
        .output()
        .expect("run curved hmac with an argument");

    assert_eq!(exit_code(&output), 2);
    assert!(output.stdout.is_empty(), "hmac produced stdout");
    assert_eq!(text(&output.stderr), "curved hmac: unexpected argument\n");
}

#[test]
fn healthcheck_accepts_a_2xx_response() {
    let server = OneShotServer::start(200);
    let port = server.port();

    let output = curved()
        .arg("healthcheck")
        .env("PORT", port.to_string())
        .env("CURVED_UI_TOKEN", "test-token")
        .output()
        .expect("run curved healthcheck");

    assert_eq!(exit_code(&output), 0);
    assert!(output.stdout.is_empty(), "healthcheck produced stdout");
    assert!(output.stderr.is_empty(), "healthcheck wrote to stderr");

    let request = server.request();
    assert_eq!(
        request.lines().next(),
        Some("GET /api/projects HTTP/1.1"),
        "unexpected request line: {request:?}"
    );
    assert!(
        request.contains(&format!("Host: 127.0.0.1:{port}\r\n")),
        "missing host header: {request:?}"
    );
    assert!(
        request.contains("Authorization: Bearer test-token\r\n"),
        "missing bearer header: {request:?}"
    );
    assert!(
        request.contains("Connection: close\r\n"),
        "missing close header: {request:?}"
    );
}

#[test]
fn healthcheck_rejects_a_401_response() {
    let server = OneShotServer::start(401);

    let output = curved()
        .arg("healthcheck")
        .env("PORT", server.port().to_string())
        .env("CURVED_UI_TOKEN", "test-token")
        .output()
        .expect("run curved healthcheck");

    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty(), "healthcheck produced stdout");
    assert_eq!(
        text(&output.stderr),
        "curved healthcheck: server returned HTTP 401\n"
    );
    server.request();
}

#[test]
fn healthcheck_fails_closed_without_a_token() {
    let output = curved()
        .arg("healthcheck")
        .env("PORT", "4747")
        .output()
        .expect("run curved healthcheck without a token");

    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty(), "healthcheck produced stdout");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("CURVED_UI_TOKEN"),
        "missing token diagnostic: {stderr:?}"
    );
}

#[test]
fn healthcheck_rejects_an_invalid_port() {
    let output = curved()
        .arg("healthcheck")
        .env("CURVED_UI_TOKEN", "test")
        .env("PORT", "not-a-port")
        .output()
        .expect("run curved healthcheck with an invalid port");

    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty(), "healthcheck produced stdout");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("PORT"),
        "missing port diagnostic: {stderr:?}"
    );
}

#[test]
fn reserved_subcommands_are_explicit_shells() {
    // `migrate` is implemented; it is exercised against a throwaway database
    // in `curved-testing/tests/migrate.rs` and the orchestrator's smoke run.
    for name in ["serve", "mcp"] {
        let output = curved()
            .arg(name)
            .output()
            .unwrap_or_else(|error| panic!("run curved {name}: {error}"));

        assert_eq!(exit_code(&output), 1, "curved {name} exit code");
        assert!(output.stdout.is_empty(), "curved {name} produced stdout");
        assert_eq!(
            text(&output.stderr),
            format!("curved {name}: not implemented yet\n"),
            "curved {name} stderr"
        );
    }
}

#[test]
fn help_routes_to_the_cli_before_reserved_dispatch() {
    // `migrate --help` must print the frozen help even though `migrate` is a
    // reserved subcommand: the binary detects the help flag before dispatch and
    // hands argv to the CLI, which never touches the database for help.
    let migrate = curved()
        .args(["migrate", "--help"])
        .output()
        .expect("run curved migrate --help");

    assert_eq!(exit_code(&migrate), 0, "curved migrate --help exit code");
    assert_eq!(text(&migrate.stderr), "", "curved migrate --help stderr");
    assert!(
        text(&migrate.stdout).starts_with("Usage: curved migrate\n"),
        "curved migrate --help stdout starts with the command synopsis"
    );

    let help = curved().arg("help").output().expect("run curved help");

    assert_eq!(exit_code(&help), 0, "curved help exit code");
    assert_eq!(text(&help.stderr), "", "curved help stderr");
    assert!(
        text(&help.stdout).starts_with("Usage: curved <command> [options]\n"),
        "curved help stdout starts with the top-level usage"
    );
}

#[tokio::test]
async fn leading_json_still_reaches_the_reserved_migrate_word() {
    // The CLI strips every exact `--json` before dispatch, so the binary must
    // find the reserved word behind it. A fresh database applies all thirteen
    // versions and `--json` prints them as a JSON array.
    let db = curved_testing::TestDb::create_unmigrated("cli_migrate_json")
        .await
        .expect("create test database");
    let output = curved()
        .args(["--json", "migrate"])
        .env("DATABASE_URL", db.url())
        .output()
        .expect("run curved --json migrate");

    assert_eq!(exit_code(&output), 0, "curved --json migrate exit code");
    assert_eq!(text(&output.stderr), "", "curved --json migrate stderr");
    let applied: serde_json::Value =
        serde_json::from_str(text(&output.stdout)).expect("JSON array");
    let applied = applied.as_array().expect("array of applied versions");
    assert_eq!(applied.len(), 13, "all thirteen migrations applied once");
    assert_eq!(applied[0], "0001_projects");
    assert_eq!(applied[12], "0013_claim_per_project");
}

/// A loopback listener that accepts exactly one connection, records the
/// request, answers with a fixed status, and then closes.
struct OneShotServer {
    port: u16,
    handle: JoinHandle<String>,
}

impl OneShotServer {
    fn start(status: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener
            .local_addr()
            .expect("loopback local address")
            .port();
        listener
            .set_nonblocking(true)
            .expect("non-blocking listener");

        let handle = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "healthcheck did not connect within 10 seconds"
                        );
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept a healthcheck connection: {error}"),
                }
            };
            stream.set_nonblocking(false).expect("blocking connection");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .expect("read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .expect("write timeout");

            let request = read_request(&mut stream);
            let reason = match status {
                200 => "OK",
                401 => "Unauthorized",
                _ => "Unknown",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream
                .write_all(response.as_bytes())
                .expect("write the response");
            request
        });

        Self { port, handle }
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn request(self) -> String {
        self.handle.join().expect("healthcheck server thread")
    }
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => panic!("read the healthcheck request: {error}"),
        }
    }
    String::from_utf8(buffer).expect("request is UTF-8")
}
