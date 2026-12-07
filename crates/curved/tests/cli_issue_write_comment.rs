//! Binary-level contract for `issue comment`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited `PORT`, tokens,
//! and git settings cannot change the result. Assertions pin the raw-key
//! success line, the positional/`--body-file` body resolution and their
//! exclusivity, body trimming in the stored event, agent authentication paths,
//! the usage failures, and the `IssueEvent` JSON key order.

use std::process::{Command, Output};

use curved_testing::TestDb;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test/parity/fixtures/cli/comment.md"
);

/// The trimmed contents of `test/parity/fixtures/cli/comment.md`, which is the
/// body the service stores after `--body-file`.
const FIXTURE_BODY: &str = "Reviewed the migration plan.\n\n\
                            - keep the event log append-only\n\
                            - regenerate the CLI goldens from the Node oracle";

/// The wire key order of one `IssueEvent`.
const EVENT_KEYS: [&str; 8] = [
    "id",
    "issueId",
    "kind",
    "actorType",
    "fromStatus",
    "toStatus",
    "body",
    "createdAt",
];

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

/// The full timeline of one issue as JSON events.
fn show_events(db: &TestDb, key: &str) -> Vec<serde_json::Value> {
    let shown = parse_json(&ok(db, &["--json", "issue", "show", key]));
    shown["events"]
        .as_array()
        .expect("events is an array")
        .clone()
}

#[tokio::test]
async fn issue_comment_contract() {
    let db = TestDb::create("cli_issue_write_comment")
        .await
        .expect("create test database");

    // 1. Seed a project and six issues through the binary.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );
    for (number, title) in [
        (1, "First issue"),
        (2, "Second issue"),
        (3, "Third issue"),
        (4, "Fourth issue"),
        (5, "Fifth issue"),
        (6, "Sixth issue"),
    ] {
        assert_eq!(
            ok(&db, &["issue", "add", "TAC", title]),
            format!("created issue TAC-{number} ({title})\n")
        );
    }

    // 2. A single positional body is stored verbatim and prints the raw key.
    assert_eq!(
        ok(&db, &["issue", "comment", "TAC-1", "acknowledged"]),
        "commented on TAC-1 as human\n"
    );
    let events = show_events(&db, "TAC-1");
    assert_eq!(events.len(), 2, "created + one comment");
    assert_eq!(events[1]["body"], "acknowledged");

    // 3. Multiple positional words join with exactly one space.
    assert_eq!(
        ok(&db, &["issue", "comment", "TAC-2", "multi", "word", "body"]),
        "commented on TAC-2 as human\n"
    );
    let events = show_events(&db, "TAC-2");
    assert_eq!(events[1]["body"], "multi word body");

    // 4. A zero-padded key is echoed raw even though it canonicalizes.
    assert_eq!(
        ok(&db, &["issue", "comment", "TAC-001", "padded", "note"]),
        "commented on TAC-001 as human\n"
    );
    let events = show_events(&db, "TAC-1");
    assert_eq!(events.len(), 3, "TAC-001 lands on TAC-1");
    assert_eq!(events[2]["body"], "padded note");

    // 5. `--body-file` reads the fixture and the service stores it trimmed.
    assert_eq!(
        ok(&db, &["issue", "comment", "TAC-3", "--body-file", FIXTURE]),
        "commented on TAC-3 as human\n"
    );
    let events = show_events(&db, "TAC-3");
    assert_eq!(events.len(), 2, "created + body-file comment");
    assert_eq!(events[1]["body"], FIXTURE_BODY);
    assert_eq!(events[1]["kind"], "comment");
    let human_show = ok(&db, &["issue", "show", "TAC-3"]);
    assert!(
        human_show.contains(FIXTURE_BODY),
        "human timeline shows the trimmed body: {human_show:?}"
    );

    // 6. An empty positional body reaches the service, which rejects it.
    assert_eq!(
        fail(&db, &["issue", "comment", "TAC-4", ""], 1),
        "validation: comment body must not be empty\n"
    );
    // Whitespace-only bodies are trimmed away by the same validation.
    assert_eq!(
        fail(&db, &["issue", "comment", "TAC-4", "   "], 1),
        "validation: comment body must not be empty\n"
    );

    // 7. Positional words and `--body-file` are mutually exclusive.
    assert_usage(
        &db,
        &["issue", "comment", "TAC-4", "body", "--body-file", FIXTURE],
        "issue comment accepts a body or --body-file, not both",
    );

    // 8. `--as-agent` authenticates the seeded token and attributes an agent.
    let alice = db.seed_agent("alice").await.expect("seed alice agent");
    assert_eq!(
        ok_with_token(
            &db,
            &alice,
            &["issue", "comment", "TAC-5", "--as-agent", "note"]
        ),
        "commented on TAC-5 as agent\n"
    );
    let events = show_events(&db, "TAC-5");
    assert_eq!(events.len(), 2, "created + agent comment");
    assert_eq!(events[1]["actorType"], "agent");
    assert_eq!(events[1]["body"], "note");

    // 9. `--as-agent` without a token is a service failure, not a usage one.
    assert_eq!(
        fail(&db, &["issue", "comment", "TAC-5", "--as-agent", "note"], 1),
        "not_authenticated: no agent token: create an agent with \
         \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token\n"
    );

    // 10. An explicit agent identity needs no token; only the name is checked.
    db.seed_agent("bob").await.expect("seed bob agent");
    assert_eq!(
        ok(
            &db,
            &[
                "issue", "comment", "TAC-6", "--actor", "agent", "--agent", "bob", "hi"
            ]
        ),
        "commented on TAC-6 as agent\n"
    );
    let events = show_events(&db, "TAC-6");
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["actorType"], "agent");
    assert_eq!(events[1]["body"], "hi");

    // 11. JSON prints the IssueEvent with the wire field order and nulls.
    let printed = ok(
        &db,
        &["--json", "issue", "comment", "TAC-2", "json", "body"],
    );
    let event = parse_json(&printed);
    assert_eq!(object_keys(&event), EVENT_KEYS, "event wire key order");
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-2"]));
    assert_eq!(event["issueId"], shown["id"]);
    assert_eq!(event["kind"], "comment");
    assert_eq!(event["actorType"], "human");
    assert!(event["fromStatus"].is_null(), "fromStatus is null");
    assert!(event["toStatus"].is_null(), "toStatus is null");
    assert_eq!(event["body"], "json body");
    assert!(event["id"].is_i64());
    assert!(event["createdAt"].is_string());

    // 12. Parser failures keep the Node messages and exit 2.
    assert_usage(
        &db,
        &["issue", "comment", "TAC-1", "body", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        &["issue", "comment", "TAC-1", "--actor"],
        "--actor requires a value",
    );
    assert_usage(
        &db,
        &["issue", "comment", "TAC-1", "--agent"],
        "--agent requires a value",
    );
    assert_usage(
        &db,
        &["issue", "comment", "TAC-1", "--body-file"],
        "--body-file requires a path",
    );
    assert_usage(
        &db,
        &["issue", "comment"],
        "issue comment requires <KEY> <body...> or <KEY> --body-file <path>",
    );
    assert_usage(
        &db,
        &["issue", "comment", "TAC-1"],
        "issue comment requires a body",
    );
    assert_usage(
        &db,
        &[
            "issue",
            "comment",
            "TAC-1",
            "--as-agent",
            "--actor",
            "human",
            "body",
        ],
        "--as-agent cannot be combined with --actor or --agent",
    );

    // 13. A missing body file is reported as a usage error naming the path.
    let missing = format!("/nonexistent/curved-comment-{}", std::process::id());
    let stderr = fail(
        &db,
        &["issue", "comment", "TAC-1", "--body-file", &missing],
        2,
    );
    let expected = format!("cannot read --body-file {missing}: ");
    assert!(
        stderr.starts_with(&expected),
        "missing body file output: {stderr:?}"
    );
    assert!(
        stderr.contains("\n\nUsage: curved <command> [options]\n"),
        "missing body file is a usage error: {stderr:?}"
    );
}
