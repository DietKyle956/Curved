//! Binary-level contract for `review` and `release`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited tokens and
//! `DATABASE_URL` values cannot change the result. The cases replay the
//! `claim-review-release` golden scene byte for byte, then pin the ownership
//! and status failures, the summary validation, the claim retained by
//! `review`, the claim cleared by `release`, the stored event rows, the JSON
//! issue shape, and the usage failures.

use std::process::{Command, Output};

use curved_testing::TestDb;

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

/// The JSON issue block printed by `issue show`.
fn show_json(db: &TestDb, token: &str, key: &str) -> serde_json::Value {
    parse_json(&ok_with_token(
        db,
        token,
        &["--json", "issue", "show", key, "--as-agent"],
    ))
}

#[tokio::test]
async fn agent_review_release_contract() {
    let db = TestDb::create("cli_agent_review_release")
        .await
        .expect("create test database");
    let alice = db.seed_agent("alice").await.expect("seed alice agent");
    let bob = db.seed_agent("bob").await.expect("seed bob agent");

    // 1. Seed one todo issue per claim target. TAC carries the golden scene and
    //    the unowned-issue failures, TWO the cross-owner case, and THREE, FOUR,
    //    FIVE the JSON review, JSON release, and summary-joining cases.
    for (key, name) in [
        ("TAC", "Tac"),
        ("TWO", "Two"),
        ("THREE", "Three"),
        ("FOUR", "Four"),
        ("FIVE", "Five"),
    ] {
        assert_eq!(
            ok(&db, &["project", "add", key, name]),
            format!("created project {key} ({name})\n")
        );
    }
    for (project, number, title) in [
        ("TAC", 1, "Ready one"),
        ("TAC", 2, "Second task"),
        ("TWO", 1, "Other task"),
        ("THREE", 1, "Json review task"),
        ("FOUR", 1, "Json release task"),
        ("FIVE", 1, "Summary words"),
    ] {
        assert_eq!(
            ok(&db, &["issue", "add", project, title, "--status", "todo"]),
            format!("created issue {project}-{number} ({title})\n")
        );
    }

    // 2. The golden scene: claim, release, claim, review, then the refused
    //    release from in_review. Every line is byte-exact.
    assert_eq!(
        ok_with_token(&db, &alice, &["claim", "TAC"]),
        "claimed TAC-1\n"
    );
    assert_eq!(
        ok_with_token(&db, &alice, &["release", "TAC-1"]),
        "released TAC-1\n"
    );
    assert_eq!(
        db.issue_state("TAC-1").await.expect("read issue state"),
        ("todo".to_owned(), None),
        "release returns the issue to todo and clears the claim"
    );
    assert_eq!(
        db.last_event("TAC-1").await.expect("read last event"),
        (
            "release".to_owned(),
            "agent".to_owned(),
            Some("in_progress".to_owned()),
            Some("todo".to_owned()),
            None,
        )
    );

    assert_eq!(
        ok_with_token(&db, &alice, &["claim", "TAC"]),
        "claimed TAC-1\n"
    );
    assert_eq!(
        ok_with_token(&db, &alice, &["review", "TAC-1", "Ready for review"]),
        "submitted TAC-1 for review\n"
    );
    assert_eq!(
        db.issue_state("TAC-1").await.expect("read issue state"),
        ("in_review".to_owned(), Some("alice".to_owned())),
        "review keeps the claim"
    );
    assert_eq!(
        db.last_event("TAC-1").await.expect("read last event"),
        (
            "review_submitted".to_owned(),
            "agent".to_owned(),
            Some("in_progress".to_owned()),
            Some("in_review".to_owned()),
            Some("Ready for review".to_owned()),
        ),
        "the summary is stored as the event body"
    );

    // 3. A reviewed issue cannot be reviewed again, and an in_review issue
    //    cannot be released: the status checks reject both.
    assert_eq!(
        fail_with_token(&db, &alice, &["review", "TAC-1", "again"], 1),
        "illegal_transition: issue \"TAC-1\" cannot be submitted for review from \"in_review\"\n"
    );
    assert_eq!(
        fail_with_token(&db, &alice, &["release", "TAC-1"], 1),
        "illegal_transition: issue \"TAC-1\" cannot be released from \"in_review\"\n"
    );

    // 4. An unclaimed todo issue belongs to nobody: both verbs fail on the
    //    ownership check and leave the row untouched.
    assert_eq!(
        fail_with_token(&db, &alice, &["review", "TAC-2", "looks good"], 1),
        "forbidden_transition: agent \"alice\" may not review issue \"TAC-2\" claimed by \"null\"\n"
    );
    assert_eq!(
        fail_with_token(&db, &alice, &["release", "TAC-2"], 1),
        "forbidden_transition: agent \"alice\" may not release issue \"TAC-2\" claimed by \"null\"\n"
    );
    assert_eq!(
        db.issue_state("TAC-2").await.expect("read issue state"),
        ("todo".to_owned(), None)
    );

    // 5. The summary is validated before any transaction: empty and
    //    whitespace-only summaries fail with exit 1.
    assert_eq!(
        fail_with_token(&db, &alice, &["review", "TAC-1", ""], 1),
        "validation: review summary must not be empty\n"
    );
    assert_eq!(
        fail_with_token(&db, &alice, &["review", "TAC-1", "   "], 1),
        "validation: review summary must not be empty\n"
    );

    // 6. Another agent's claim is untouchable for both review and release.
    assert_eq!(
        ok_with_token(&db, &bob, &["claim", "TWO"]),
        "claimed TWO-1\n"
    );
    assert_eq!(
        fail_with_token(&db, &alice, &["review", "TWO-1", "nope"], 1),
        "forbidden_transition: agent \"alice\" may not review issue \"TWO-1\" claimed by \"bob\"\n"
    );
    assert_eq!(
        fail_with_token(&db, &alice, &["release", "TWO-1"], 1),
        "forbidden_transition: agent \"alice\" may not release issue \"TWO-1\" claimed by \"bob\"\n"
    );
    assert_eq!(
        db.issue_state("TWO-1").await.expect("read issue state"),
        ("in_progress".to_owned(), Some("bob".to_owned()))
    );
    assert_eq!(
        ok_with_token(&db, &bob, &["release", "TWO-1"]),
        "released TWO-1\n"
    );
    assert_eq!(
        db.issue_state("TWO-1").await.expect("read issue state"),
        ("todo".to_owned(), None)
    );

    // 7. JSON review prints the submitted issue with the wire key order, and
    //    the stored row agrees.
    assert_eq!(
        ok_with_token(&db, &bob, &["claim", "THREE"]),
        "claimed THREE-1\n"
    );
    let printed = parse_json(&ok_with_token(
        &db,
        &bob,
        &["--json", "review", "THREE-1", "json", "summary"],
    ));
    assert_eq!(object_keys(&printed), ISSUE_KEYS, "review issue key order");
    assert_eq!(printed["key"], "THREE-1");
    assert_eq!(printed["status"], "in_review");
    assert_eq!(printed["claimedBy"], "bob");
    let shown = show_json(&db, &bob, "THREE-1");
    for field in ISSUE_KEYS {
        assert_eq!(printed[field], shown[field], "review field {field}");
    }
    assert_eq!(
        db.issue_state("THREE-1").await.expect("read issue state"),
        ("in_review".to_owned(), Some("bob".to_owned()))
    );
    assert_eq!(
        db.last_event("THREE-1").await.expect("read last event").4,
        Some("json summary".to_owned()),
        "multiple summary words join with one space"
    );

    // 8. JSON release prints the released issue after the claim is cleared.
    assert_eq!(
        ok_with_token(&db, &bob, &["claim", "FOUR"]),
        "claimed FOUR-1\n"
    );
    let printed = parse_json(&ok_with_token(&db, &bob, &["--json", "release", "FOUR-1"]));
    assert_eq!(object_keys(&printed), ISSUE_KEYS, "release issue key order");
    assert_eq!(printed["key"], "FOUR-1");
    assert_eq!(printed["status"], "todo");
    assert!(printed["claimedBy"].is_null(), "release clears the claim");
    let shown = show_json(&db, &bob, "FOUR-1");
    for field in ISSUE_KEYS {
        assert_eq!(printed[field], shown[field], "release field {field}");
    }
    assert_eq!(
        db.issue_state("FOUR-1").await.expect("read issue state"),
        ("todo".to_owned(), None)
    );
    assert_eq!(
        db.last_event("FOUR-1").await.expect("read last event"),
        (
            "release".to_owned(),
            "agent".to_owned(),
            Some("in_progress".to_owned()),
            Some("todo".to_owned()),
            None,
        )
    );

    // 9. The positional words join with one space and the service trims the
    //    result before storing it.
    assert_eq!(
        ok_with_token(&db, &alice, &["claim", "FIVE"]),
        "claimed FIVE-1\n"
    );
    assert_eq!(
        ok_with_token(&db, &alice, &["review", "FIVE-1", "  multi", "word  "]),
        "submitted FIVE-1 for review\n"
    );
    assert_eq!(
        db.last_event("FIVE-1").await.expect("read last event").4,
        Some("multi word".to_owned())
    );
    assert_eq!(
        db.issue_state("FIVE-1").await.expect("read issue state"),
        ("in_review".to_owned(), Some("alice".to_owned()))
    );

    // 10. A missing token is a service failure, not a usage one, and it does
    //     not depend on the issue existing.
    let no_token = "not_authenticated: no agent token: create an agent with \
                    \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token\n";
    assert_eq!(fail(&db, &["review", "TAC-1", "no", "token"], 1), no_token);
    assert_eq!(fail(&db, &["release", "TAC-1"], 1), no_token);

    // 11. Parser failures keep the Node messages and exit 2 before the token
    //     is read.
    assert_usage(&db, &["review"], "review requires <KEY> <summary...>");
    assert_usage(
        &db,
        &["review", "TAC-1"],
        "review requires <KEY> <summary...>",
    );
    assert_usage(
        &db,
        &["review", "TAC-1", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(&db, &["release"], "release requires <KEY>");
    assert_usage(
        &db,
        &["release", "TAC-1", "TAC-2"],
        "release accepts exactly one KEY argument",
    );
    assert_usage(
        &db,
        &["release", "TAC-1", "--bogus"],
        "unknown option \"--bogus\"",
    );
}
