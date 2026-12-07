//! Binary-level contract for `issue relate` and `issue unrelate`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited `PORT`, tokens,
//! and git settings cannot change the result. Assertions pin the human lines
//! (raw positionals), idempotent add/remove, cross-project edges, JSON key
//! order and payloads, relation event bodies for humans and agents, actor
//! authorization, and the usage failures.

use std::process::{Command, Output};

use curved_testing::TestDb;

/// Runs the real binary with a cleared environment plus the database and the
/// given agent token.
fn curved_with_token(db: &TestDb, args: &[&str], token: &str) -> Output {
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
fn ok_with_token(db: &TestDb, args: &[&str], token: &str) -> String {
    let output = curved_with_token(db, args, token);
    assert_eq!(
        exit_code(&output),
        0,
        "curved {args:?} failed: {}",
        text(&output.stderr)
    );
    assert_eq!(text(&output.stderr), "", "curved {args:?} wrote to stderr");
    text(&output.stdout).to_owned()
}

fn ok(db: &TestDb, args: &[&str]) -> String {
    ok_with_token(db, args, "")
}

/// Asserts a specific failure code with an empty stdout and returns stderr.
fn fail_with_token(db: &TestDb, args: &[&str], code: i32, token: &str) -> String {
    let output = curved_with_token(db, args, token);
    assert_eq!(exit_code(&output), code, "curved {args:?} exit code");
    assert_eq!(
        text(&output.stdout),
        "",
        "curved {args:?} wrote to stdout on error"
    );
    text(&output.stderr).to_owned()
}

fn fail(db: &TestDb, args: &[&str], code: i32) -> String {
    fail_with_token(db, args, code, "")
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

/// The relation events on one issue timeline, in event order.
fn relation_events(shown: &serde_json::Value) -> Vec<serde_json::Value> {
    shown["events"]
        .as_array()
        .expect("events is an array")
        .iter()
        .filter(|event| event["kind"] == "relation")
        .cloned()
        .collect()
}

/// Parses one relation event body.
fn event_body(event: &serde_json::Value) -> serde_json::Value {
    serde_json::from_str(
        event["body"]
            .as_str()
            .expect("relation event body is a string"),
    )
    .expect("relation event body is JSON")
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
async fn issue_write_relate_contract() {
    let db = TestDb::create("cli_issue_write_relate")
        .await
        .expect("create test database");

    // 1. Seed two projects through the binary.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Blocked", "work"]),
        "created issue TAC-1 (Blocked work)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Blocking", "work"]),
        "created issue TAC-2 (Blocking work)\n"
    );
    assert_eq!(
        ok(&db, &["project", "add", "OTH", "Other"]),
        "created project OTH (Other)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "add", "OTH", "Other", "work"]),
        "created issue OTH-1 (Other work)\n"
    );

    // 2. A human add prints the relation line and records one event on the
    //    blocked issue.
    assert_eq!(
        ok(&db, &["issue", "relate", "TAC-1", "TAC-2"]),
        "added relation: TAC-2 blocks TAC-1\n"
    );
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        shown["relations"],
        serde_json::json!({ "blocks": [], "blockedBy": ["TAC-2"] })
    );
    let events = relation_events(&shown);
    assert_eq!(events.len(), 1, "one relation event after the add");
    assert_eq!(events[0]["actorType"], "human");
    assert!(events[0]["fromStatus"].is_null(), "fromStatus is null");
    assert!(events[0]["toStatus"].is_null(), "toStatus is null");
    let body = event_body(&events[0]);
    assert_eq!(body["blocking"], "TAC-2");
    assert_eq!(body["blocked"], "TAC-1");
    assert!(body.get("removed").is_none(), "add body omits removed");
    assert!(body.get("agent").is_none(), "human body omits agent");

    // 3. A duplicate add is idempotent: same line, exit 0, no second event.
    //    The JSON payload is the Issue with the pinned key order.
    let added = ok(&db, &["--json", "issue", "relate", "TAC-1", "TAC-2"]);
    let issue = parse_json(&added);
    assert_eq!(object_keys(&issue), ISSUE_KEYS, "issue wire key order");
    assert_eq!(issue["key"], "TAC-1");
    assert_eq!(
        issue["relations"],
        serde_json::json!({ "blocks": [], "blockedBy": ["TAC-2"] })
    );
    assert!(issue["claimedBy"].is_null(), "a relation needs no claim");
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        relation_events(&shown).len(),
        1,
        "duplicate add wrote no event"
    );

    // 4. Unrelate removes the edge and records a removal event; repeating it
    //    is idempotent in both the human and JSON forms.
    assert_eq!(
        ok(&db, &["issue", "unrelate", "TAC-1", "TAC-2"]),
        "removed relation: TAC-2 blocks TAC-1\n"
    );
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    let events = relation_events(&shown);
    assert_eq!(events.len(), 2, "add then removal events");
    assert_eq!(events[1]["actorType"], "human");
    let body = event_body(&events[1]);
    assert_eq!(body["blocking"], "TAC-2");
    assert_eq!(body["blocked"], "TAC-1");
    assert_eq!(body["removed"], true);

    assert_eq!(
        ok(&db, &["issue", "unrelate", "TAC-1", "TAC-2"]),
        "removed relation: TAC-2 blocks TAC-1\n"
    );
    let removed = ok(&db, &["--json", "issue", "unrelate", "TAC-1", "TAC-2"]);
    let removed = parse_json(&removed);
    assert_eq!(object_keys(&removed), ISSUE_KEYS);
    assert_eq!(
        removed["relations"],
        serde_json::json!({ "blocks": [], "blockedBy": [] })
    );
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        relation_events(&shown).len(),
        2,
        "duplicate unrelate wrote no event"
    );

    // 5. Relations span projects in either direction.
    assert_eq!(
        ok(&db, &["issue", "relate", "TAC-1", "OTH-1"]),
        "added relation: OTH-1 blocks TAC-1\n"
    );
    let cross = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        cross["relations"],
        serde_json::json!({ "blocks": [], "blockedBy": ["OTH-1"] })
    );
    let other = parse_json(&ok(&db, &["--json", "issue", "show", "OTH-1"]));
    assert_eq!(
        other["relations"],
        serde_json::json!({ "blocks": ["TAC-1"], "blockedBy": [] })
    );
    assert_eq!(
        ok(&db, &["issue", "unrelate", "TAC-1", "OTH-1"]),
        "removed relation: OTH-1 blocks TAC-1\n"
    );

    // 6. A self-relation fails validation before any lookup; an unknown key is
    //    not_found.
    assert_eq!(
        fail(&db, &["issue", "relate", "TAC-1", "TAC-001"], 1),
        "validation: issue \"TAC-1\" cannot block itself\n"
    );
    assert_eq!(
        fail(&db, &["issue", "unrelate", "TAC-1", "TAC-1"], 1),
        "validation: issue \"TAC-1\" cannot block itself\n"
    );
    assert_eq!(
        fail(&db, &["issue", "relate", "TAC-1", "TAC-099"], 1),
        "not_found: issue \"TAC-99\" not found\n"
    );
    assert_eq!(
        fail(&db, &["issue", "relate", "TAC-9", "TAC-1"], 1),
        "not_found: issue \"TAC-9\" not found\n"
    );

    // 7. Git and system actors may not change relations.
    assert_eq!(
        fail(
            &db,
            &["issue", "relate", "TAC-1", "TAC-2", "--actor", "git"],
            1
        ),
        "forbidden_transition: actor \"git\" may not add a relation to issue \"TAC-1\"\n"
    );
    assert_eq!(
        fail(
            &db,
            &["issue", "unrelate", "TAC-1", "TAC-2", "--actor", "system"],
            1,
        ),
        "forbidden_transition: actor \"system\" may not remove a relation from issue \"TAC-1\"\n"
    );

    // 8. `--as-agent` authenticates the token, attributes the event to the
    //    agent, and needs no claim.
    let token = db.seed_agent("alice").await.expect("seed agent");
    assert_eq!(
        ok_with_token(
            &db,
            &["issue", "relate", "TAC-1", "TAC-2", "--as-agent"],
            &token,
        ),
        "added relation: TAC-2 blocks TAC-1\n"
    );
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        shown["relations"],
        serde_json::json!({ "blocks": [], "blockedBy": ["TAC-2"] })
    );
    assert!(
        shown["claimedBy"].is_null(),
        "agent relation needs no claim"
    );
    let events = relation_events(&shown);
    let agent_add = events.last().expect("agent add event");
    assert_eq!(agent_add["actorType"], "agent");
    let body = event_body(agent_add);
    assert_eq!(body["blocking"], "TAC-2");
    assert_eq!(body["blocked"], "TAC-1");
    assert_eq!(body["agent"], "alice");

    assert_eq!(
        ok_with_token(
            &db,
            &["issue", "unrelate", "TAC-1", "TAC-2", "--as-agent"],
            &token,
        ),
        "removed relation: TAC-2 blocks TAC-1\n"
    );
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        shown["relations"],
        serde_json::json!({ "blocks": [], "blockedBy": [] })
    );
    let events = relation_events(&shown);
    let agent_remove = events.last().expect("agent removal event");
    assert_eq!(agent_remove["actorType"], "agent");
    let body = event_body(agent_remove);
    assert_eq!(body["removed"], true);
    assert_eq!(body["agent"], "alice");

    // 9. `--as-agent` with an empty token fails authentication.
    let stderr = fail(&db, &["issue", "relate", "TAC-1", "TAC-2", "--as-agent"], 1);
    assert!(
        stderr.starts_with("not_authenticated: no agent token"),
        "empty token stderr: {stderr:?}"
    );

    // 10. The human line prints the raw positionals.
    assert_eq!(
        ok(&db, &["issue", "relate", "TAC-001", "TAC-02"]),
        "added relation: TAC-02 blocks TAC-001\n"
    );
    assert_eq!(
        ok(&db, &["issue", "unrelate", "TAC-001", "TAC-02"]),
        "removed relation: TAC-02 blocks TAC-001\n"
    );

    // 11. Mixed actor flags and malformed positionals are usage errors.
    assert_usage(
        &db,
        &[
            "issue",
            "unrelate",
            "TAC-1",
            "TAC-2",
            "--as-agent",
            "--agent",
            "alice",
        ],
        "--as-agent cannot be combined with --actor or --agent",
    );
    assert_usage(
        &db,
        &[
            "issue",
            "relate",
            "TAC-1",
            "TAC-2",
            "--as-agent",
            "--actor",
            "human",
        ],
        "--as-agent cannot be combined with --actor or --agent",
    );
    assert_usage(
        &db,
        &["issue", "relate", "TAC-1"],
        "issue relate requires <BLOCKED> <BLOCKING>",
    );
    assert_usage(
        &db,
        &["issue", "unrelate"],
        "issue unrelate requires <BLOCKED> <BLOCKING>",
    );
    assert_usage(
        &db,
        &["issue", "relate", "TAC-1", "TAC-2", "TAC-3"],
        "issue relate accepts exactly <BLOCKED> <BLOCKING>",
    );
    assert_usage(
        &db,
        &["issue", "unrelate", "TAC-1", "TAC-2", "TAC-3"],
        "issue unrelate accepts exactly <BLOCKED> <BLOCKING>",
    );
    assert_usage(
        &db,
        &["issue", "relate", "TAC-1", "TAC-2", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        &["issue", "relate", "TAC-1", "TAC-2", "--actor"],
        "--actor requires a value",
    );
}
