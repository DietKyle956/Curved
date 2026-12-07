//! Binary-level contract for `git-branch`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited `PORT`, tokens,
//! and git settings cannot change the result. Assertions pin the golden
//! transcript: the human branch line, canonical key handling, the JSON key
//! order, the title-slug rules (ASCII-only, 60-character cap, no trailing
//! dash), the unknown-issue failure, and the usage failures.

use std::process::{Command, Output};

use curved_testing::TestDb;

/// The title the parity fixture seeds for TAC-1: 59 lowercase letters followed
/// by a space and three more, so the 60-character slug slice ends in a dash
/// that the branch name strips.
const DASH_TITLE_TAIL: &str = " bbb";

/// A long title mixing punctuation and non-ASCII letters. Under the Node slug
/// rules it lowercases to ASCII runs, collapses everything else to one dash,
/// and stops at exactly 60 characters.
const LONG_TITLE: &str = "A title with punctuation, unicode (Ünïcode), and many words \
                          that goes well past the sixty character cap";

/// Runs the real binary with a cleared environment plus the throwaway database
/// and an empty agent token.
fn curved(db: &TestDb, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_curved"))
        .args(args)
        .env_clear()
        .env("DATABASE_URL", db.url())
        .env("CURVED_AGENT_TOKEN", "")
        .output()
        .expect("run curved")
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("process output is UTF-8")
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().expect("process exited normally")
}

/// Asserts success with an empty stderr and returns stdout.
fn ok(db: &TestDb, args: &[&str]) -> String {
    let output = curved(db, args);
    assert_eq!(
        exit_code(&output),
        0,
        "curved {args:?} failed: {}",
        text(&output.stderr)
    );
    assert_eq!(text(&output.stderr), "", "curved {args:?} wrote to stderr");
    text(&output.stdout).to_owned()
}

/// Asserts a specific failure code with an empty stdout and returns stderr.
fn fail(db: &TestDb, args: &[&str], code: i32) -> String {
    let output = curved(db, args);
    assert_eq!(exit_code(&output), code, "curved {args:?} exit code");
    assert_eq!(
        text(&output.stdout),
        "",
        "curved {args:?} wrote to stdout on error"
    );
    text(&output.stderr).to_owned()
}

fn parse_json(output: &str) -> serde_json::Value {
    serde_json::from_str(output).expect("output is JSON")
}

fn object_keys(value: &serde_json::Value) -> Vec<&str> {
    value
        .as_object()
        .expect("value is an object")
        .keys()
        .map(String::as_str)
        .collect()
}

/// A usage failure: exit 2, no stdout, and the message followed by the global
/// usage block.
fn assert_usage(db: &TestDb, args: &[&str], message: &str) {
    let stderr = fail(db, args, 2);
    let expected = format!("{message}\n\nUsage: curved <command> [options]\n");
    assert!(
        stderr.starts_with(&expected),
        "curved {args:?} usage output: {stderr:?}"
    );
}

#[tokio::test]
async fn git_branch_contract() {
    let db = TestDb::create("cli_agent_git_branch")
        .await
        .expect("create test database");

    // 1. Seed a project and three issues through the binary. TAC-1's title
    //    yields a 60-character slug whose final character is a dash.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );
    let dash_title = format!("{}{DASH_TITLE_TAIL}", "a".repeat(59));
    for (number, title) in [
        (1, dash_title.as_str()),
        (2, "Fix login bug"),
        (3, LONG_TITLE),
    ] {
        assert_eq!(
            ok(&db, &["issue", "add", "TAC", title]),
            format!("created issue TAC-{number} ({title})\n")
        );
    }

    // 2. The truncated slug ends in a dash that must be stripped, leaving 59
    //    characters after `TAC-1-`.
    let expected_dash = format!("TAC-1-{}\n", "a".repeat(59));
    assert_eq!(ok(&db, &["git-branch", "TAC-1"]), expected_dash);

    // 3. A zero-padded key is canonicalized before building the branch.
    assert_eq!(ok(&db, &["git-branch", "TAC-002"]), "TAC-2-fix-login-bug\n");

    // 4. `--json` prints the canonical key and branch in that wire order.
    let printed = ok(&db, &["--json", "git-branch", "TAC-2"]);
    assert_eq!(
        printed,
        "{\n  \"key\": \"TAC-2\",\n  \"branch\": \"TAC-2-fix-login-bug\"\n}\n"
    );
    let value = parse_json(&printed);
    assert_eq!(object_keys(&value), ["key", "branch"]);
    assert_eq!(value["key"], "TAC-2");
    assert_eq!(value["branch"], "TAC-2-fix-login-bug");

    // 5. Long punctuation-and-unicode titles produce the Node slug: lowercase
    //    ASCII only, non-alphanumerics collapse to one dash, 60-character cap.
    assert_eq!(
        ok(&db, &["git-branch", "TAC-3"]),
        "TAC-3-a-title-with-punctuation-unicode-n-code-and-many-words-that\n"
    );

    // 6. An unknown issue is a service failure, not a usage one.
    assert_eq!(
        fail(&db, &["git-branch", "TAC-9"], 1),
        "not_found: issue \"TAC-9\" not found\n"
    );

    // 7. A malformed key keeps the validation text and exits 1.
    assert_eq!(
        fail(&db, &["git-branch", "bad"], 1),
        "validation: issue key \"bad\" must match ^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$\n"
    );

    // 8. Parser failures keep the Node messages and exit 2.
    assert_usage(&db, &["git-branch"], "git-branch requires <KEY>");
    assert_usage(
        &db,
        &["git-branch", "TAC-1", "TAC-2"],
        "git-branch accepts exactly one KEY argument",
    );
    assert_usage(
        &db,
        &["git-branch", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        &["git-branch", "TAC-1", "--bogus"],
        "unknown option \"--bogus\"",
    );
}
