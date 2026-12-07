//! Binary-level contract for `issue label`.
//!
//! Each case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment. Assertions pin the
//! replacement messages, key canonicalization, the `labels` timeline event
//! (one per replacement, never one per label), the JSON wire key order, and the
//! usage failures. Project scoping of label rows is an application/database
//! concern that the CLI cannot observe, so it is not asserted here.

use std::process::{Command, Output};

use curved_testing::TestDb;

/// Runs the real binary with a cleared environment plus the two values the CLI
/// reads: the throwaway database and an empty agent token.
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

/// Fetches the `issue show --json` payload for `key`.
fn show(db: &TestDb, key: &str) -> serde_json::Value {
    parse_json(&ok(db, &["--json", "issue", "show", key]))
}

/// The `kind` of every timeline event, in order.
fn event_kinds(payload: &serde_json::Value) -> Vec<&str> {
    payload["events"]
        .as_array()
        .expect("events is an array")
        .iter()
        .map(|event| event["kind"].as_str().expect("event kind is a string"))
        .collect()
}

fn label_events(payload: &serde_json::Value) -> Vec<&serde_json::Value> {
    payload["events"]
        .as_array()
        .expect("events is an array")
        .iter()
        .filter(|event| event["kind"] == "labels")
        .collect()
}

/// Returns the value of the human `labels:` line in a show block.
fn show_labels_line(show: &str) -> String {
    show.lines()
        .find(|line| line.starts_with("labels: "))
        .expect("show block has a labels line")
        .to_string()
}

#[tokio::test]
async fn issue_label_write_contract() {
    let db = TestDb::create("cli_issue_write_label")
        .await
        .expect("create test database");

    // 1. Seed the project and issue through the binary.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Label", "target"]),
        "created issue TAC-1 (Label target)\n"
    );

    // 2. Setting two labels prints them in normalized (sorted) order.
    assert_eq!(
        ok(&db, &["issue", "label", "TAC-1", "ui", "bug"]),
        "set labels on TAC-1: bug, ui\n"
    );
    assert_eq!(
        show_labels_line(&ok(&db, &["issue", "show", "TAC-1"])),
        "labels: bug, ui"
    );

    // The first replacement is exactly one `labels` event, not one per label.
    let after_first = show(&db, "TAC-1");
    assert_eq!(after_first["labels"], serde_json::json!(["bug", "ui"]));
    assert_eq!(event_kinds(&after_first), ["created", "labels"]);
    assert_eq!(label_events(&after_first).len(), 1);
    assert_eq!(label_events(&after_first)[0]["actorType"], "human");

    // 3. The second replacement replaces the whole set with one label and
    //    appends exactly one more `labels` event.
    assert_eq!(
        ok(&db, &["issue", "label", "TAC-1", "zeta"]),
        "set labels on TAC-1: zeta\n"
    );
    let after_second = show(&db, "TAC-1");
    assert_eq!(after_second["labels"], serde_json::json!(["zeta"]));
    assert_eq!(
        event_kinds(&after_second),
        ["created", "labels", "labels"],
        "one labels event per replacement"
    );
    let labels = label_events(&after_second);
    assert_eq!(labels.len(), 2, "two replacements, two events");
    assert_eq!(
        labels.len() - label_events(&after_first).len(),
        1,
        "the second replacement appends exactly one labels event"
    );
    let body = labels[1]["body"]
        .as_str()
        .expect("labels event body is a JSON string");
    assert_eq!(
        parse_json(body),
        serde_json::json!({ "labels": ["zeta"] }),
        "the event records the replacement set"
    );

    // 4. No label positionals clears the set and prints `-`.
    assert_eq!(
        ok(&db, &["issue", "label", "TAC-1"]),
        "set labels on TAC-1: -\n"
    );
    let after_clear = show(&db, "TAC-1");
    assert_eq!(after_clear["labels"], serde_json::json!([]));
    assert_eq!(
        label_events(&after_clear).len(),
        3,
        "clearing is its own replacement"
    );

    // 5. A zero-padded key canonicalizes in the message and on the issue.
    assert_eq!(
        ok(&db, &["issue", "label", "TAC-001", "bug"]),
        "set labels on TAC-1: bug\n"
    );

    // 6. `--json` prints the issue in the pinned wire key order.
    let json_issue = parse_json(&ok(
        &db,
        &["--json", "issue", "label", "TAC-1", "ui", "bug"],
    ));
    assert_eq!(object_keys(&json_issue), ISSUE_KEYS, "issue wire key order");
    assert_eq!(json_issue["key"], "TAC-1");
    assert_eq!(json_issue["labels"], serde_json::json!(["bug", "ui"]));
    assert_eq!(
        object_keys(&json_issue["relations"]),
        ["blocks", "blockedBy"],
        "relations wire key order"
    );

    // 7. An agent actor may not set labels; the use case rejects it.
    assert_eq!(
        fail(
            &db,
            &[
                "issue", "label", "TAC-1", "bug", "--actor", "agent", "--agent", "bot",
            ],
            1,
        ),
        "forbidden_transition: actor \"agent\" may not set labels on issue \"TAC-1\"\n"
    );
    // Promoted agent? `--agent` must not be smuggled in under a human actor.
    assert_eq!(
        fail(
            &db,
            &["issue", "label", "TAC-1", "bug", "--agent", "bot"],
            1
        ),
        "validation: agent identity \"bot\" requires actor \"agent\", got \"human\"\n"
    );

    // 8. Unknown keys report not_found.
    assert_eq!(
        fail(&db, &["issue", "label", "TAC-99", "bug"], 1),
        "not_found: issue \"TAC-99\" not found\n"
    );

    // 9. Usage mistakes exit 2 with the message and the global usage block.
    assert_usage(&db, &["issue", "label"], "issue label requires <KEY>");
    assert_usage(
        &db,
        &["issue", "label", "TAC-1", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        &["issue", "label", "--bogus", "TAC-1"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        &["issue", "label", "TAC-1", "--actor"],
        "--actor requires a value",
    );
    assert_usage(
        &db,
        &["issue", "label", "TAC-1", "--agent"],
        "--agent requires a value",
    );
}
