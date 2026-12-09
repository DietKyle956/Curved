//! End-to-end checks for the reserved subcommand contracts.
//!
//! Every test spawns the real binary with a cleared environment so inherited
//! `PORT`, tokens, or git settings cannot change the result.

use std::io::Write;
use std::process::{Command, Output, Stdio};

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
fn mcp_answers_initialize_and_exits_cleanly_on_stdin_eof() {
    // `curved mcp` is a stdio server: one NDJSON initialize request in, one
    // JSON response line out, then a clean exit on EOF. It must not print
    // anything else on either stream.
    let mut child = curved()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn curved mcp");

    child
        .stdin
        .as_mut()
        .expect("piped stdin")
        .write_all(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"curved-test\",\"version\":\"0.0.0\"}}}\n",
        )
        .expect("write initialize request");
    drop(child.stdin.take());

    let output = child.wait_with_output().expect("wait for curved mcp");

    assert_eq!(exit_code(&output), 0, "curved mcp exit code");
    assert_eq!(text(&output.stderr), "", "curved mcp stderr");

    let stdout = text(&output.stdout);
    let mut lines = stdout.lines();
    let line = lines.next().expect("one initialize response line");
    assert_eq!(lines.next(), None, "exactly one stdout line");

    let response: serde_json::Value =
        serde_json::from_str(line).expect("initialize response is JSON");
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        response["result"]["capabilities"]["tools"]["listChanged"],
        true
    );
    assert_eq!(response["result"]["serverInfo"]["name"], "curved");
    assert_eq!(response["result"]["serverInfo"]["version"], "0.0.0");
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

#[tokio::test]
async fn migrate_prints_the_applied_versions_then_reports_up_to_date() {
    // The human output stays comma-joined versions for a fresh database and
    // the single `already up to date` line when nothing is pending.
    let db = curved_testing::TestDb::create_unmigrated("cli_migrate_text")
        .await
        .expect("create test database");

    let first = curved()
        .arg("migrate")
        .env("DATABASE_URL", db.url())
        .output()
        .expect("run curved migrate");
    assert_eq!(exit_code(&first), 0, "curved migrate exit code");
    assert_eq!(text(&first.stderr), "", "curved migrate stderr");
    let applied = text(&first.stdout);
    let versions: Vec<&str> = applied
        .strip_suffix('\n')
        .expect("migrate output ends with a newline")
        .split(", ")
        .collect();
    assert_eq!(versions.len(), 13, "all thirteen versions are printed");
    assert_eq!(versions[0], "0001_projects");
    assert_eq!(versions[12], "0013_claim_per_project");

    let second = curved()
        .arg("migrate")
        .env("DATABASE_URL", db.url())
        .output()
        .expect("run curved migrate again");
    assert_eq!(exit_code(&second), 0, "second curved migrate exit code");
    assert_eq!(text(&second.stderr), "", "second curved migrate stderr");
    assert_eq!(text(&second.stdout), "already up to date\n");
}
