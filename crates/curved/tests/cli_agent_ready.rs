//! Binary-level contract for `ready`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited tokens and
//! connection settings cannot change the result. Assertions pin the golden
//! `ready-queue` transcript: the human table, the agent path, the `busy:` line
//! scoped to the caller's active claims, the `ReadyQueue` JSON key order and
//! nulls, project-key validation, and the usage failures.

use std::process::{Command, Output};

use curved_testing::TestDb;

/// The `not_authenticated` failure the oracle prints when `ready` runs without
/// a token.
const NOT_AUTHENTICATED: &str = "not_authenticated: no agent token: create an agent with \
                                \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token\n";

/// The golden human table for the seeded scene: TAC-1 is the only ready issue
/// (TAC-1 blocks TAC-2) and the reader holds no claims.
const READY_TABLE: &str = "TAC-1\t3\ttodo\tReady one\nbusy: -\n";

/// The `ReadyQueue` JSON template. `@ALLOWED@` carries the transition list,
/// which differs between human and agent readers; timestamps are normalized by
/// [`assert_ready_json`].
const READY_JSON_TEMPLATE: &str = concat!(
    "{\n",
    "  \"ready\": [\n",
    "    {\n",
    "      \"id\": 1,\n",
    "      \"key\": \"TAC-1\",\n",
    "      \"projectId\": 1,\n",
    "      \"projectKey\": \"TAC\",\n",
    "      \"number\": 1,\n",
    "      \"title\": \"Ready one\",\n",
    "      \"description\": \"\",\n",
    "      \"status\": \"todo\",\n",
    "      \"isSpec\": false,\n",
    "      \"allowedTransitions\": [\n",
    "@ALLOWED@\n",
    "      ],\n",
    "      \"priority\": 3,\n",
    "      \"parentId\": null,\n",
    "      \"parentKey\": null,\n",
    "      \"blockedReason\": null,\n",
    "      \"claimedBy\": null,\n",
    "      \"labels\": [],\n",
    "      \"relations\": {\n",
    "        \"blocks\": [\n",
    "          \"TAC-2\"\n",
    "        ],\n",
    "        \"blockedBy\": []\n",
    "      },\n",
    "      \"createdAt\": \"<timestamp>\",\n",
    "      \"updatedAt\": \"<timestamp>\"\n",
    "    }\n",
    "  ],\n",
    "  \"busy\": []\n",
    "}\n",
);

/// The transition block a human reader sees on a `todo` issue.
const HUMAN_TRANSITIONS: &str = "        \"backlog\",\n        \"in_progress\"";

/// The transition block an agent reader sees on a `todo` issue.
const AGENT_TRANSITIONS: &str = "        \"in_progress\"";

/// Runs the real binary with a cleared environment plus the throwaway database
/// and the given agent token.
fn curved_with_token(db: &TestDb, token: &str, args: &[&str]) -> Output {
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
fn ok_with_token(db: &TestDb, token: &str, args: &[&str]) -> String {
    let output = curved_with_token(db, token, args);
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
    ok_with_token(db, "", args)
}

/// Asserts a specific failure code with an empty stdout and returns stderr.
fn fail_with_token(db: &TestDb, token: &str, args: &[&str], code: i32) -> String {
    let output = curved_with_token(db, token, args);
    assert_eq!(exit_code(&output), code, "curved {args:?} exit code");
    assert_eq!(
        text(&output.stdout),
        "",
        "curved {args:?} wrote to stdout on error"
    );
    text(&output.stderr).to_owned()
}

fn fail(db: &TestDb, args: &[&str], code: i32) -> String {
    fail_with_token(db, "", args, code)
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

/// Asserts the pretty `ReadyQueue` JSON byte-for-byte after replacing the
/// generated timestamps with the golden placeholder.
fn assert_ready_json(output: &str, allowed: &str) {
    let value: serde_json::Value = serde_json::from_str(output).expect("ready output is JSON");
    let created = value["ready"][0]["createdAt"]
        .as_str()
        .expect("createdAt is a string")
        .to_owned();
    let updated = value["ready"][0]["updatedAt"]
        .as_str()
        .expect("updatedAt is a string")
        .to_owned();
    assert!(!created.is_empty(), "createdAt is non-empty");
    let normalized = output
        .replace(&format!("\"{created}\""), "\"<timestamp>\"")
        .replace(&format!("\"{updated}\""), "\"<timestamp>\"");
    assert_eq!(
        normalized,
        READY_JSON_TEMPLATE.replace("@ALLOWED@", allowed),
        "ReadyQueue JSON shape"
    );
}

#[tokio::test]
async fn cli_agent_ready_contract() {
    let db = TestDb::create("cli_agent_ready")
        .await
        .expect("create test database");

    // 1. Seed the golden scene: TAC-1 and TAC-2 todo, TAC-1 blocks TAC-2,
    //    agent alice.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "Ready one", "--status", "todo"]
        ),
        "created issue TAC-1 (Ready one)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "Blocked one", "--status", "todo"]
        ),
        "created issue TAC-2 (Blocked one)\n"
    );
    let _ = ok(&db, &["issue", "relate", "TAC-2", "TAC-1"]);
    let alice = db.seed_agent("alice").await.expect("seed alice agent");

    // 2. No token and no `--human` is a service failure, not a usage one; a
    //    blank token trims to the same failure.
    assert_eq!(fail(&db, &["ready"], 1), NOT_AUTHENTICATED);
    assert_eq!(
        fail_with_token(&db, "   ", &["ready"], 1),
        NOT_AUTHENTICATED
    );

    // 3. `--human` reads as a human and lists the ready backlog; it never
    //    reads the token, so a bogus token changes nothing.
    assert_eq!(ok(&db, &["ready", "--human"]), READY_TABLE);
    assert_eq!(
        ok_with_token(&db, "not-a-real-token", &["ready", "--human"]),
        READY_TABLE
    );
    // 4. A project positional narrows the same result.
    assert_eq!(ok(&db, &["ready", "TAC", "--human"]), READY_TABLE);
    // 5. Human JSON: full `Issue` objects, `ready` then `busy`, nulls intact.
    let human_json = ok(&db, &["--json", "ready", "--human"]);
    assert_ready_json(&human_json, HUMAN_TRANSITIONS);

    // 6. The agent token resolves the agent and lists the same backlog, with
    //    agent-relative transitions.
    assert_eq!(ok_with_token(&db, &alice, &["ready"]), READY_TABLE);
    assert_eq!(ok_with_token(&db, &alice, &["ready", "TAC"]), READY_TABLE);
    let agent_json = ok_with_token(&db, &alice, &["--json", "ready"]);
    assert_ready_json(&agent_json, AGENT_TRANSITIONS);

    // 7. Parser failures keep the Node messages and exit 2, before any token
    //    is read.
    assert_usage(&db, &["ready", "--bogus"], "unknown option \"--bogus\"");
    assert_usage(
        &db,
        &["ready", "TAC", "TWO"],
        "ready accepts at most one PROJECT argument",
    );
    assert_usage(
        &db,
        &["ready", "TAC", "--human", "--bogus"],
        "unknown option \"--bogus\"",
    );

    // 8. A malformed project key is a validation failure; an unknown one is
    //    not_found. Both keep exit 1 for humans and agents.
    let malformed = fail(&db, &["ready", "tac", "--human"], 1);
    assert_eq!(
        malformed,
        "validation: project key \"tac\" must match ^[A-Z][A-Z0-9]{1,9}$\n"
    );
    assert_eq!(
        fail_with_token(&db, &alice, &["ready", "tac"], 1),
        malformed
    );
    let unknown = fail(&db, &["ready", "ZZZ", "--human"], 1);
    assert_eq!(unknown, "not_found: project \"ZZZ\" not found\n");
    assert_eq!(fail_with_token(&db, &alice, &["ready", "ZZZ"], 1), unknown);

    // 9. A claimed issue is busy, not ready. TAC-2 stays blocked because
    //    TAC-1 is not done, so the ready table is empty and the busy line
    //    names the caller's active claim.
    assert_eq!(
        ok_with_token(&db, &alice, &["claim", "TAC"]),
        "claimed TAC-1\n"
    );
    let busy_tac = "busy: TAC-1\n";
    assert_eq!(ok_with_token(&db, &alice, &["ready"]), busy_tac);
    assert_eq!(ok_with_token(&db, &alice, &["ready", "TAC"]), busy_tac);
    // A human reader never sees the agent's claims.
    assert_eq!(ok(&db, &["ready", "TAC", "--human"]), "busy: -\n");
    assert_eq!(ok(&db, &["ready", "--human"]), "busy: -\n");

    // 10. The busy line is scoped to the project argument and ordered by
    //     project key, then issue number.
    assert_eq!(
        ok(&db, &["project", "add", "TWO", "Two"]),
        "created project TWO (Two)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TWO", "Other task", "--status", "todo"]
        ),
        "created issue TWO-1 (Other task)\n"
    );
    assert_eq!(
        ok_with_token(&db, &alice, &["claim", "TWO"]),
        "claimed TWO-1\n"
    );
    assert_eq!(
        ok_with_token(&db, &alice, &["ready"]),
        "busy: TAC-1, TWO-1\n"
    );
    assert_eq!(ok_with_token(&db, &alice, &["ready", "TAC"]), busy_tac);
    assert_eq!(
        ok_with_token(&db, &alice, &["ready", "TWO"]),
        "busy: TWO-1\n"
    );
    // A human reader still sees no busy line even with claims in scope.
    assert_eq!(ok(&db, &["ready", "--human"]), "busy: -\n");

    // 11. JSON carries the busy keys in the same order and keeps the top-level
    //     key order.
    let busy_json = ok_with_token(&db, &alice, &["--json", "ready"]);
    let value: serde_json::Value = serde_json::from_str(&busy_json).expect("busy JSON");
    assert_eq!(
        value
            .as_object()
            .expect("ready queue is an object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["ready", "busy"]
    );
    assert_eq!(value["ready"], serde_json::json!([]));
    assert_eq!(
        value["busy"],
        serde_json::json!(["TAC-1", "TWO-1"]),
        "busy keys are scoped and ordered"
    );
    // The same JSON scoped to one project only names that project's claim.
    let scoped = ok_with_token(&db, &alice, &["--json", "ready", "TAC"]);
    let scoped_value: serde_json::Value = serde_json::from_str(&scoped).expect("scoped JSON");
    assert_eq!(scoped_value["busy"], serde_json::json!(["TAC-1"]));
}
