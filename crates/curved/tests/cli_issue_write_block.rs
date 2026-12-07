//! Binary-level contract for `issue block` and `issue unblock`.
//!
//! The test drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment. It pins Node's validation
//! order (argument shape before the token check), the exact human lines, the
//! Issue JSON key order, and the state changes: a block records the reason,
//! returns the issue to `todo`, and clears the claim; an unblock clears the
//! reason only for a human actor.

use std::process::{Command, Output};

use curved_testing::TestDb;

/// Runs the real binary with a cleared environment plus the throwaway database
/// and the supplied agent token.
fn curved(db: &TestDb, token: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_curved"))
        .args(args)
        .env_clear()
        .env("DATABASE_URL", db.url())
        .env("CURVED_AGENT_TOKEN", token)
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
fn ok(db: &TestDb, token: &str, args: &[&str]) -> String {
    let output = curved(db, token, args);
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
fn fail(db: &TestDb, token: &str, args: &[&str], code: i32) -> String {
    let output = curved(db, token, args);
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
fn assert_usage(db: &TestDb, token: &str, args: &[&str], message: &str) {
    let stderr = fail(db, token, args, 2);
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

const NO_TOKEN_ERROR: &str = "not_authenticated: no agent token: create an agent with \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token\n";

#[tokio::test]
async fn issue_block_unblock_contract() {
    let db = TestDb::create("cli_issue_write_block")
        .await
        .expect("create test database");
    let token = db.seed_agent("alpha").await.expect("seed agent alpha");

    // Seed the project and a todo issue, then make it claimable.
    assert_eq!(
        ok(&db, "", &["project", "add", "BLK", "Blocking"]),
        "created project BLK (Blocking)\n"
    );
    assert_eq!(
        ok(
            &db,
            "",
            &[
                "issue", "add", "BLK", "Blocking", "target", "--status", "todo"
            ],
        ),
        "created issue BLK-1 (Blocking target)\n"
    );

    // 1. Argument-shape checks run before the token check.
    assert_usage(
        &db,
        "",
        &["issue", "block", "BLK-1"],
        "issue block requires a reason",
    );
    assert_usage(
        &db,
        "",
        &["issue", "block"],
        "issue block requires <KEY> <reason...>",
    );
    assert_usage(
        &db,
        "",
        &["issue", "block", "BLK-1", "reason", "--bogus"],
        "unknown option \"--bogus\"",
    );

    // 2. A well-formed block with a blank token is an authentication failure.
    assert_eq!(
        fail(&db, "", &["issue", "block", "BLK-1", "reason", "words"], 1),
        NO_TOKEN_ERROR
    );

    // 3. Claim the issue as the seeded agent.
    assert_eq!(
        ok(
            &db,
            "",
            &[
                "issue",
                "move",
                "BLK-1",
                "in_progress",
                "--actor",
                "agent",
                "--agent",
                "alpha",
            ],
        ),
        "moved BLK-1 to in_progress\n"
    );
    let claimed: serde_json::Value =
        parse_json(&ok(&db, "", &["--json", "issue", "show", "BLK-1"]));
    assert_eq!(claimed["status"], "in_progress");
    assert_eq!(claimed["claimedBy"], "alpha");

    // 4. Blocking records the joined reason, returns the issue to todo, and
    // clears the claim.
    assert_eq!(
        ok(
            &db,
            &token,
            &["issue", "block", "BLK-1", "waiting", "on", "design"],
        ),
        "blocked BLK-1\n"
    );
    let blocked: serde_json::Value =
        parse_json(&ok(&db, "", &["--json", "issue", "show", "BLK-1"]));
    assert_eq!(blocked["status"], "todo");
    assert_eq!(blocked["blockedReason"], "waiting on design");
    assert!(blocked["claimedBy"].is_null(), "claim is cleared");
    let shown = ok(&db, "", &["issue", "show", "BLK-1"]);
    assert!(
        shown.contains("blocked_reason: waiting on design"),
        "show output: {shown:?}"
    );
    assert!(shown.contains("claimed_by: -"), "show output: {shown:?}");
    let events = blocked["events"].as_array().expect("events array");
    let event = events.last().expect("a blocked event");
    assert_eq!(event["kind"], "blocked");
    assert_eq!(event["actorType"], "agent");
    assert_eq!(event["body"], "waiting on design");
    assert_eq!(event["fromStatus"], "in_progress");
    assert_eq!(event["toStatus"], "todo");

    // 5. A human unblock clears the reason; JSON keeps the pinned key order.
    let unblocked_json = ok(&db, "", &["issue", "unblock", "BLK-1", "--json"]);
    let unblocked = parse_json(&unblocked_json);
    assert_eq!(object_keys(&unblocked), ISSUE_KEYS);
    assert_eq!(unblocked["key"], "BLK-1");
    assert_eq!(unblocked["status"], "todo");
    assert!(unblocked["blockedReason"].is_null(), "reason is cleared");
    assert!(unblocked["claimedBy"].is_null(), "claim stays cleared");

    // 6. A second issue covers the block JSON payload and the human unblock
    // line.
    assert_eq!(
        ok(
            &db,
            "",
            &[
                "issue", "add", "BLK", "Second", "target", "--status", "todo"
            ],
        ),
        "created issue BLK-2 (Second target)\n"
    );
    assert_eq!(
        ok(
            &db,
            "",
            &[
                "issue",
                "move",
                "BLK-2",
                "in_progress",
                "--actor",
                "agent",
                "--agent",
                "alpha",
            ],
        ),
        "moved BLK-2 to in_progress\n"
    );
    let blocked_json = ok(
        &db,
        &token,
        &["issue", "block", "BLK-2", "second", "reason", "--json"],
    );
    let blocked_second = parse_json(&blocked_json);
    assert_eq!(object_keys(&blocked_second), ISSUE_KEYS);
    assert_eq!(blocked_second["key"], "BLK-2");
    assert_eq!(blocked_second["status"], "todo");
    assert_eq!(blocked_second["blockedReason"], "second reason");
    assert!(blocked_second["claimedBy"].is_null());
    assert_eq!(
        ok(&db, "", &["issue", "unblock", "BLK-2"]),
        "unblocked BLK-2\n"
    );
    let after = parse_json(&ok(&db, "", &["--json", "issue", "show", "BLK-2"]));
    assert!(after["blockedReason"].is_null(), "reason is cleared");

    // 7. An agent actor may not unblock; the service rejects it before any
    // issue lookup.
    assert_eq!(
        fail(
            &db,
            "",
            &[
                "issue", "unblock", "BLK-2", "--actor", "agent", "--agent", "alpha"
            ],
            1,
        ),
        "forbidden_transition: actor \"agent\" may not unblock issue \"BLK-2\"\n"
    );
    assert_eq!(
        fail(&db, "", &["issue", "unblock", "BLK-2", "--actor", "git"], 1,),
        "forbidden_transition: actor \"git\" may not unblock issue \"BLK-2\"\n"
    );

    // 8. Unblock parsing and usage errors.
    assert_usage(
        &db,
        "",
        &["issue", "unblock"],
        "issue unblock requires <KEY>",
    );
    assert_usage(
        &db,
        "",
        &["issue", "unblock", "BLK-1", "BLK-2"],
        "issue unblock accepts exactly one KEY argument",
    );
    assert_usage(
        &db,
        "",
        &["issue", "unblock", "BLK-1", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        "",
        &["issue", "unblock", "BLK-1", "--actor"],
        "--actor requires a value",
    );
    assert_usage(
        &db,
        "",
        &["issue", "unblock", "BLK-1", "--agent"],
        "--agent requires a value",
    );
}
