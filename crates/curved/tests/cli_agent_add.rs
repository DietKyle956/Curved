//! Binary-level contract for `agent add`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment. Assertions pin the human and
//! JSON success text byte-for-byte against the `agent-add` golden, the minted
//! token's format and one-way storage, that the token authenticates through an
//! already implemented command, and the duplicate, arity, and validation
//! failures.

use std::process::{Command, Output};

use curved_testing::TestDb;

/// The wire key order of one created agent.
const AGENT_KEYS: [&str; 4] = ["id", "name", "createdAt", "token"];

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
fn fail(db: &TestDb, args: &[&str], code: i32) -> String {
    let output = curved_with_token(db, "", args);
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

/// A minted token is `crv_` plus 32 base64url characters.
fn assert_token_shape(token: &str) {
    assert_eq!(token.len(), 36, "token length: {token:?}");
    let body = token.strip_prefix("crv_").expect("token starts with crv_");
    assert!(
        body.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "token body is base64url: {token:?}"
    );
}

#[tokio::test]
async fn agent_add_contract() {
    let db = TestDb::create("cli_agent_add")
        .await
        .expect("create test database");

    // Seed a project and an issue so the minted token has a real target to
    // authenticate against.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "First issue"]),
        "created issue TAC-1 (First issue)\n"
    );

    // 1. The human success text is exactly the golden shape.
    let alice_stdout = ok(&db, &["agent", "add", "alice"]);
    let alice_prefix = "created agent alice\ntoken: ";
    assert!(
        alice_stdout.starts_with(alice_prefix),
        "human success output: {alice_stdout:?}"
    );
    assert!(
        alice_stdout.ends_with('\n'),
        "human success ends with a newline: {alice_stdout:?}"
    );
    let alice_token = &alice_stdout[alice_prefix.len()..alice_stdout.len() - 1];
    assert_eq!(
        alice_stdout,
        format!("created agent alice\ntoken: {alice_token}\n")
    );
    assert_token_shape(alice_token);

    // 2. The row stores only the lowercase SHA-256 hex digest, never the token.
    let stored_hash = db
        .agent_token_hash("alice")
        .await
        .expect("alice row")
        .expect("alice exists");
    assert_eq!(stored_hash.len(), 64, "sha-256 hex length");
    assert!(
        stored_hash
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f')),
        "token hash is lowercase hex: {stored_hash:?}"
    );
    assert_ne!(stored_hash, alice_token, "the raw token is never stored");
    // Postgres computes the same SHA-256 the token codec uses, so the stored
    // hash must equal it exactly.
    let expected_hash = db
        .sha256_hex(alice_token)
        .await
        .expect("sha-256 of the minted token");
    assert_eq!(stored_hash, expected_hash, "stored hash is sha-256(token)");
    let leaking = db
        .agents_with_token_hash(alice_token)
        .await
        .expect("count rows whose hash is the raw token");
    assert_eq!(leaking, 0, "no row stores the raw token as its hash");

    // 3. JSON success is the flat created-agent object in wire key order with
    //    two-space indentation and a trailing newline.
    let bob_stdout = ok(&db, &["--json", "agent", "add", "bob"]);
    let bob = parse_json(&bob_stdout);
    assert_eq!(object_keys(&bob), AGENT_KEYS, "agent wire key order");
    assert_eq!(bob["id"].as_i64(), Some(2), "second agent id");
    assert_eq!(bob["name"], "bob");
    let created_at = bob["createdAt"].as_str().expect("createdAt is a string");
    assert!(!created_at.is_empty(), "createdAt is populated");
    let bob_token = bob["token"].as_str().expect("token is a string");
    assert_token_shape(bob_token);
    assert_ne!(bob_token, alice_token, "every mint is distinct");
    assert_eq!(
        bob_stdout,
        format!(
            "{{\n  \"id\": 2,\n  \"name\": \"bob\",\n  \"createdAt\": \"{created_at}\",\n  \
             \"token\": \"{bob_token}\"\n}}\n"
        )
    );

    // 4. Duplicate names keep the service message and exit 1.
    assert_eq!(
        fail(&db, &["agent", "add", "alice"], 1),
        "duplicate: agent \"alice\" already exists\n"
    );

    // 5. Arity failures are usage errors (exit 2) with the message and usage.
    assert_usage(
        &db,
        &["agent", "add", "alice", "extra"],
        "agent add requires exactly one name",
    );
    assert_usage(&db, &["agent", "add"], "agent add requires <name>");
    assert_usage(
        &db,
        &["agent", "add", "--force"],
        "unknown option \"--force\"",
    );

    // 6. An empty name is a validation failure, not a usage one.
    assert_eq!(
        fail(&db, &["agent", "add", ""], 1),
        "validation: agent name must not be empty\n"
    );

    // 7. Missing and unknown subcommands match the oracle.
    assert_usage(&db, &["agent"], "agent requires a subcommand (add)");
    assert_usage(&db, &["agent", "list"], "unknown agent subcommand \"list\"");

    // 8. Failed attempts created no rows; only alice and bob exist.
    let agents = db.agent_count().await.expect("count agents");
    assert_eq!(agents, 2, "failed commands insert nothing");

    // 9. The minted token authenticates through an implemented path: the
    //    already-ported `issue comment --as-agent` hashes it and finds alice.
    assert_eq!(
        ok_with_token(
            &db,
            alice_token,
            &[
                "issue",
                "comment",
                "TAC-1",
                "minted token works",
                "--as-agent"
            ]
        ),
        "commented on TAC-1 as agent\n"
    );
}
