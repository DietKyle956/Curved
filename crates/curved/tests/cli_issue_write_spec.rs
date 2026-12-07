//! Binary-level contract for `issue spec` and `issue unspec`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment. Assertions pin the human
//! lines, canonical keys, the backlog-to-todo normalization, the in-review
//! rejection, the untouched status after unmarking, the sixth list column, the
//! JSON key order and `isSpec`, and the usage failures.

use std::process::{Command, Output};

use curved_testing::TestDb;

/// Runs the real binary with a cleared environment plus the two values the
/// CLI reads: the throwaway database and an empty agent token.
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

/// The wire key order of one issue object.
const ISSUE_KEYS: [&str; 19] = [
    "id",
    "key",
    "projectId",
    "projectKey",
    "number",
    "title",
    "description",
    "status",
    "isSpec",
    "allowedTransitions",
    "priority",
    "parentId",
    "parentKey",
    "blockedReason",
    "claimedBy",
    "labels",
    "relations",
    "createdAt",
    "updatedAt",
];

#[tokio::test]
async fn issue_write_spec_contract() {
    let db = TestDb::create("cli_issue_write_spec")
        .await
        .expect("create test database");

    // 1. Seed the project through the binary.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );

    // 2. A fresh backlog issue is not a spec.
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Plan", "task"]),
        "created issue TAC-1 (Plan task)\n"
    );
    let backlog = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(backlog["status"], "backlog");
    assert_eq!(backlog["isSpec"], false);

    // 3. Marking a backlog issue with a padded key canonicalizes the key and
    //    normalizes the status to todo in the same write.
    assert_eq!(
        ok(&db, &["issue", "spec", "TAC-001"]),
        "marked TAC-1 as a spec\n"
    );
    let marked = ok(&db, &["issue", "show", "TAC-1"]);
    let lines: Vec<&str> = marked.lines().collect();
    assert_eq!(lines[0], "key: TAC-1");
    assert_eq!(lines[1], "status: todo");
    assert_eq!(lines[2], "spec: yes");

    // 4. Marking does not move an in-review issue: the service rejects it and
    //    leaves the issue untouched.
    assert_eq!(
        ok(
            &db,
            &[
                "issue",
                "add",
                "TAC",
                "Review",
                "task",
                "--status",
                "in_review"
            ]
        ),
        "created issue TAC-2 (Review task)\n"
    );
    assert_eq!(
        fail(&db, &["issue", "spec", "TAC-2"], 1),
        "validation: issue \"TAC-2\" cannot become a spec from \"in_review\"; move it first\n"
    );
    let review = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-2"]));
    assert_eq!(review["status"], "in_review");
    assert_eq!(review["isSpec"], false);

    // 5. Unmarking reports the canonical key and preserves the status. The
    //    padded key is accepted here too.
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Second", "plan", "--spec"]),
        "created issue TAC-3 (Second plan)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "unspec", "TAC-003"]),
        "unmarked TAC-3 as a spec\n"
    );
    let unmarked = ok(&db, &["issue", "show", "TAC-3"]);
    let unmarked_lines: Vec<&str> = unmarked.lines().collect();
    assert_eq!(unmarked_lines[1], "status: todo");
    assert_eq!(unmarked_lines[2], "spec: no");

    // 6. JSON prints the updated issue with the pinned wire key order.
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Json", "plan"]),
        "created issue TAC-4 (Json plan)\n"
    );
    let spec_json = parse_json(&ok(&db, &["--json", "issue", "spec", "TAC-4"]));
    assert_eq!(object_keys(&spec_json), ISSUE_KEYS, "issue wire key order");
    assert_eq!(spec_json["key"], "TAC-4");
    assert_eq!(spec_json["status"], "todo");
    assert_eq!(spec_json["isSpec"], true);

    // 7. The sixth list column shows the spec marker.
    assert_eq!(
        ok(&db, &["issue", "list", "TAC"]),
        "TAC-1\ttodo\t3\tPlan task\t-\tspec\n\
         TAC-2\tin_review\t3\tReview task\t-\t-\n\
         TAC-3\ttodo\t3\tSecond plan\t-\t-\n\
         TAC-4\ttodo\t3\tJson plan\t-\tspec\n"
    );

    // 8. Usage mistakes exit 2 with the message and the global usage block.
    assert_usage(&db, &["issue", "spec"], "issue spec requires <KEY>");
    assert_usage(&db, &["issue", "unspec"], "issue unspec requires <KEY>");
    assert_usage(
        &db,
        &["issue", "spec", "TAC-1", "extra"],
        "issue spec accepts exactly one KEY argument",
    );
    assert_usage(
        &db,
        &["issue", "unspec", "TAC-1", "extra"],
        "issue unspec accepts exactly one KEY argument",
    );
    assert_usage(
        &db,
        &["issue", "spec", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        &["issue", "unspec", "--bogus"],
        "unknown option \"--bogus\"",
    );
}
