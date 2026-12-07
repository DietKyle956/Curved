//! Binary-level contract for `issue move`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment. The cases pin the human
//! success line, the legal-edge graph per actor (human, git, agent), the agent
//! claim side effect and its busy fence, key canonicalization, the optional
//! `--body` status event on the `issue show` timeline, the moved-issue JSON key
//! order, and the usage failures.
//!
//! `issue move` names an agent with `--actor agent --agent <name>` and needs no
//! token, so every case runs with an empty `CURVED_AGENT_TOKEN`; the agent is
//! created through `TestDb::seed_agent` so the service can resolve the name.

use std::process::{Command, Output};

use curved_testing::TestDb;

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

/// True when `value` is `YYYY-MM-DDTHH:MM:SS.mmmZ`, the shape every issue
/// timestamp uses. Checked by hand so the test needs no regex dependency.
fn is_millisecond_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 24 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let separator = match index {
            4 | 7 => Some(b'-'),
            10 => Some(b'T'),
            13 | 16 => Some(b':'),
            19 => Some(b'.'),
            23 => Some(b'Z'),
            _ => None,
        };
        let valid = match separator {
            Some(expected) => *byte == expected,
            None => byte.is_ascii_digit(),
        };
        if !valid {
            return false;
        }
    }
    true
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
async fn issue_move_contract() {
    let db = TestDb::create("cli_issue_move")
        .await
        .expect("create test database");

    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );

    // Seed the statuses each actor case needs. Keys are assigned in creation
    // order: TAC-1 backlog, TAC-2 todo, TAC-3 in_progress, TAC-4..6 todo.
    assert_eq!(
        ok(
            &db,
            &[
                "issue", "add", "TAC", "Backlog", "task", "--status", "backlog"
            ]
        ),
        "created issue TAC-1 (Backlog task)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "Todo", "task", "--status", "todo"]
        ),
        "created issue TAC-2 (Todo task)\n"
    );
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
                "in_progress"
            ],
        ),
        "created issue TAC-3 (Review task)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "History", "task", "--status", "todo"]
        ),
        "created issue TAC-4 (History task)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "Claimed", "task", "--status", "todo"]
        ),
        "created issue TAC-5 (Claimed task)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "Second", "task", "--status", "todo"]
        ),
        "created issue TAC-6 (Second task)\n"
    );

    // 1. The human legal edge prints exactly the Node line.
    assert_eq!(
        ok(&db, &["issue", "move", "TAC-1", "todo"]),
        "moved TAC-1 to todo\n"
    );

    // 2. An edge outside the graph keeps the service's illegal_transition text.
    assert_eq!(
        fail(&db, &["issue", "move", "TAC-2", "done"], 1),
        "illegal_transition: issue \"TAC-2\" cannot move from \"todo\" to \"done\"\n"
    );

    // 3. The git actor may take in_progress -> in_review only.
    assert_eq!(
        ok(
            &db,
            &["issue", "move", "TAC-3", "in_review", "--actor", "git"],
        ),
        "moved TAC-3 to in_review\n"
    );
    assert_eq!(
        fail(
            &db,
            &["issue", "move", "TAC-2", "in_progress", "--actor", "git"],
            1,
        ),
        "forbidden_transition: git may not move issue \"TAC-2\" from \"todo\" to \"in_progress\"\n"
    );

    // 4. An agent move names its identity and claims the issue on the way in.
    //    Moving as an agent needs no token, so this runs with the empty token.
    let _worker_token = db.seed_agent("worker").await.expect("seed agent");
    assert_eq!(
        ok(
            &db,
            &[
                "issue",
                "move",
                "TAC-5",
                "in_progress",
                "--actor",
                "agent",
                "--agent",
                "worker",
            ],
        ),
        "moved TAC-5 to in_progress\n"
    );
    let claimed = ok(&db, &["issue", "show", "TAC-5"]);
    assert!(
        claimed.contains("status: in_progress\n"),
        "claiming move status: {claimed:?}"
    );
    assert!(
        claimed.contains("claimed_by: worker\n"),
        "claiming move claimed_by: {claimed:?}"
    );

    // 5. `--actor agent` without `--agent` is the service's validation error,
    //    not a CLI usage error.
    assert_eq!(
        fail(
            &db,
            &["issue", "move", "TAC-6", "in_progress", "--actor", "agent"],
            1,
        ),
        "validation: actor \"agent\" requires an agent identity\n"
    );

    // 6. One active claim per agent and project: the same agent may not claim a
    //    second unclaimed todo issue until it releases TAC-5.
    assert_eq!(
        fail(
            &db,
            &[
                "issue",
                "move",
                "TAC-6",
                "in_progress",
                "--actor",
                "agent",
                "--agent",
                "worker",
            ],
            1,
        ),
        "agent_busy: agent \"worker\" already holds issue \"TAC-5\"\n"
    );

    // 7. A zero-padded key canonicalizes in the success line.
    assert_eq!(
        ok(&db, &["issue", "move", "TAC-001", "backlog"]),
        "moved TAC-1 to backlog\n"
    );

    // 8. JSON mode prints the moved issue in the pinned wire key order with the
    //    updated status.
    let moved_json = ok(
        &db,
        &[
            "--json",
            "issue",
            "move",
            "TAC-4",
            "in_progress",
            "--body",
            "Tests pass",
        ],
    );
    let moved = parse_json(&moved_json);
    assert_eq!(object_keys(&moved), ISSUE_KEYS, "issue wire key order");
    assert_eq!(moved["key"], "TAC-4");
    assert_eq!(moved["status"], "in_progress");
    assert!(moved["claimedBy"].is_null(), "a human move claims nothing");
    assert!(is_millisecond_timestamp(
        moved["updatedAt"].as_str().expect("updated_at is a string")
    ));

    // 9. The `--body` text becomes the status event body on the timeline.
    let history = ok(&db, &["issue", "show", "TAC-4"]);
    let status_event = history
        .lines()
        .find(|line| line.contains("\tstatus\t"))
        .expect("the claim move appended a status event");
    let columns: Vec<&str> = status_event.split('\t').collect();
    assert_eq!(columns.len(), 5, "timeline row columns: {status_event:?}");
    assert_eq!(columns[1], "status");
    assert_eq!(columns[2], "human");
    assert!(
        is_millisecond_timestamp(columns[3]),
        "status event timestamp: {status_event:?}"
    );
    assert_eq!(columns[4], "Tests pass");

    // 10. Usage failures: missing arguments, extra positionals, unknown
    //     options, and a value option with no value.
    assert_usage(
        &db,
        &["issue", "move"],
        "issue move requires <KEY> <status>",
    );
    assert_usage(
        &db,
        &["issue", "move", "TAC-1"],
        "issue move requires <KEY> <status>",
    );
    assert_usage(
        &db,
        &["issue", "move", "TAC-1", "todo", "extra"],
        "issue move requires exactly <KEY> <status>",
    );
    assert_usage(
        &db,
        &["issue", "move", "TAC-1", "todo", "--as-agent"],
        "unknown option \"--as-agent\"",
    );
    assert_usage(
        &db,
        &["issue", "move", "TAC-1", "todo", "--body"],
        "--body requires a value",
    );
}
