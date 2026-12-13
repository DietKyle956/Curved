//! Binary-level contract for the `issue add`, `issue list`, and `issue show`
//! surfaces.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited `PORT`, tokens,
//! and git settings cannot change the result. Assertions pin the creation
//! messages, key canonicalization, the human table and show block, the JSON
//! key order clients depend on, the filters, and the usage failures.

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

fn assert_timestamp(value: &str) {
    assert!(
        is_millisecond_timestamp(value),
        "not an ISO-8601 millisecond timestamp: {value:?}"
    );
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
async fn issue_read_contract() {
    let db = TestDb::create("cli_issue_read")
        .await
        .expect("create test database");

    // 1. Seed the project through the binary.
    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );

    // 2. The first issue takes number 1 in the new project.
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "First", "issue"]),
        "created issue TAC-1 (First issue)\n"
    );

    // 3. A child carries its parent, explicit priority, and description.
    assert_eq!(
        ok(
            &db,
            &[
                "issue",
                "add",
                "TAC",
                "Child",
                "task",
                "--parent",
                "TAC-1",
                "--priority",
                "2",
                "--description",
                "Child body",
            ],
        ),
        "created issue TAC-2 (Child task)\n"
    );
    let child: serde_json::Value = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-2"]));
    assert_eq!(child["status"], "backlog");
    assert_eq!(child["priority"], 2);
    assert_eq!(child["description"], "Child body");
    assert_eq!(child["parentKey"], "TAC-1");

    // 4. A zero-padded parent key canonicalizes to TAC-1.
    assert_eq!(
        ok(
            &db,
            &[
                "issue", "add", "TAC", "Second", "child", "--parent", "TAC-001",
            ],
        ),
        "created issue TAC-3 (Second child)\n"
    );
    let second: serde_json::Value = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-3"]));
    assert_eq!(second["number"], 3);
    assert_eq!(second["parentKey"], "TAC-1");

    // 5. A spec starts in todo and is marked on every read surface.
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Plan", "spec", "--spec"]),
        "created issue TAC-4 (Plan spec)\n"
    );
    let spec: serde_json::Value = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-4"]));
    assert_eq!(spec["isSpec"], true);
    assert_eq!(spec["status"], "todo");

    // 6. A spec may not start in backlog.
    assert_eq!(
        fail(
            &db,
            &[
                "issue", "add", "TAC", "Bad", "spec", "--spec", "--status", "backlog",
            ],
            1,
        ),
        "validation: a spec issue must start in \"todo\", not \"backlog\"\n"
    );

    // 7. The table lists every issue in project/number order with six columns.
    let all_rows = "TAC-1\tbacklog\t3\tFirst issue\t-\t-\n\
                    TAC-2\tbacklog\t2\tChild task\t-\t-\n\
                    TAC-3\tbacklog\t3\tSecond child\t-\t-\n\
                    TAC-4\ttodo\t3\tPlan spec\t-\tspec\n";
    assert_eq!(ok(&db, &["issue", "list"]), all_rows);
    assert_eq!(ok(&db, &["issue", "list", "TAC"]), all_rows);

    // 8. Status filters trim the table without reordering it.
    assert_eq!(
        ok(&db, &["issue", "list", "TAC", "--status", "backlog"]),
        "TAC-1\tbacklog\t3\tFirst issue\t-\t-\n\
         TAC-2\tbacklog\t2\tChild task\t-\t-\n\
         TAC-3\tbacklog\t3\tSecond child\t-\t-\n"
    );
    assert_eq!(
        ok(&db, &["issue", "list", "TAC", "--status", "todo"]),
        "TAC-4\ttodo\t3\tPlan spec\t-\tspec\n"
    );

    let list_json = ok(&db, &["--json", "issue", "list", "TAC"]);
    let parsed = parse_json(&list_json);
    let issues = parsed.as_array().expect("issue list is an array");
    assert_eq!(issues.len(), 4, "four issues in the list");
    assert_eq!(
        issues
            .iter()
            .map(|issue| issue["key"].as_str().expect("issue key"))
            .collect::<Vec<_>>(),
        ["TAC-1", "TAC-2", "TAC-3", "TAC-4"]
    );
    for issue in issues {
        assert_eq!(object_keys(issue), ISSUE_KEYS, "issue wire key order");
        let relations = &issue["relations"];
        assert_eq!(
            object_keys(relations),
            ["blocks", "blockedBy"],
            "relations wire key order"
        );
        assert_eq!(relations["blocks"], serde_json::json!([]));
        assert_eq!(relations["blockedBy"], serde_json::json!([]));
        assert_eq!(issue["labels"], serde_json::json!([]));
        assert!(issue["blockedReason"].is_null(), "blocked reason is null");
        assert!(issue["claimedBy"].is_null(), "claimed by is null");
        assert!(issue["allowedTransitions"].is_array());
        assert_timestamp(issue["createdAt"].as_str().expect("created_at is a string"));
        assert_timestamp(issue["updatedAt"].as_str().expect("updated_at is a string"));
    }
    assert!(issues[0]["parentId"].is_null(), "TAC-1 has no parent id");
    assert!(issues[0]["parentKey"].is_null(), "TAC-1 has no parent key");
    assert_eq!(issues[1]["isSpec"], false);
    assert_eq!(issues[2]["isSpec"], false);
    assert_eq!(issues[3]["isSpec"], true);
    assert!(issues[3]["parentId"].is_null(), "TAC-4 has no parent id");
    assert_eq!(issues[3]["parentKey"], serde_json::Value::Null);

    // 9. The human show block canonicalizes the key and pins every field.
    let show = ok(&db, &["issue", "show", "TAC-001"]);
    let lines: Vec<&str> = show.lines().collect();
    assert_eq!(lines.len(), 20, "show block line count: {show:?}");
    assert_eq!(lines[0], "key: TAC-1");
    assert_eq!(lines[1], "status: backlog");
    assert_eq!(lines[2], "spec: no");
    assert_eq!(lines[3], "priority: 3");
    assert_eq!(lines[4], "title: First issue");
    assert_eq!(lines[5], "description: ");
    assert_eq!(lines[6], "parent: -");
    assert_eq!(lines[7], "children: 2");
    assert_eq!(lines[8], "  TAC-2\tbacklog\tChild task");
    assert_eq!(lines[9], "  TAC-3\tbacklog\tSecond child");
    assert_eq!(lines[10], "labels: -");
    assert_eq!(lines[11], "blocks: -");
    assert_eq!(lines[12], "blocked_by: -");
    assert_eq!(lines[13], "blocked_reason: -");
    assert_eq!(lines[14], "claimed_by: -");
    let created_at = lines[15]
        .strip_prefix("created_at: ")
        .expect("created_at line");
    assert_timestamp(created_at);
    let updated_at = lines[16]
        .strip_prefix("updated_at: ")
        .expect("updated_at line");
    assert_timestamp(updated_at);
    assert_eq!(lines[17], "");
    assert_eq!(lines[18], "timeline:");
    let event: Vec<&str> = lines[19].split('\t').collect();
    assert_eq!(event.len(), 5, "timeline row columns: {show:?}");
    assert_eq!(event[0], "1");
    assert_eq!(event[1], "created");
    assert_eq!(event[2], "human");
    assert_timestamp(event[3]);
    assert_eq!(event[4], "-");

    // 10. The JSON show block keeps the issue order, then events and children.
    let show_json = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        object_keys(&show_json),
        [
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
            "events",
            "children",
        ]
    );
    let events = show_json["events"].as_array().expect("events is an array");
    assert_eq!(events.len(), 1, "one event on a fresh issue");
    assert_eq!(
        object_keys(&events[0]),
        [
            "id",
            "issueId",
            "kind",
            "actorType",
            "fromStatus",
            "toStatus",
            "body",
            "createdAt",
        ]
    );
    assert_eq!(events[0]["issueId"], show_json["id"]);
    assert_eq!(events[0]["kind"], "created");
    assert_eq!(events[0]["actorType"], "human");
    assert!(events[0]["fromStatus"].is_null(), "fromStatus is null");
    assert_eq!(events[0]["toStatus"], "backlog");
    assert!(events[0]["body"].is_null(), "body is null");
    assert_timestamp(events[0]["createdAt"].as_str().expect("event created_at"));
    let children = show_json["children"]
        .as_array()
        .expect("children is an array");
    assert_eq!(children.len(), 2, "two children");
    assert_eq!(object_keys(&children[0]), ["key", "title", "status"]);
    assert_eq!(children[0]["key"], "TAC-2");
    assert_eq!(children[0]["title"], "Child task");
    assert_eq!(children[0]["status"], "backlog");
    assert_eq!(children[1]["key"], "TAC-3");
    assert_eq!(children[1]["title"], "Second child");
    assert_eq!(children[1]["status"], "backlog");

    // 11. Unknown keys and projects report not_found, exit 1.
    assert_eq!(
        fail(&db, &["issue", "show", "TAC-009"], 1),
        "not_found: issue \"TAC-9\" not found\n"
    );
    assert_eq!(
        fail(&db, &["issue", "list", "NOPE"], 1),
        "not_found: project \"NOPE\" not found\n"
    );

    // 12. Usage mistakes exit 2 with the message and the global usage block.
    assert_usage(
        &db,
        &["issue"],
        "issue requires a subcommand (add, edit, list, label, comment, block, unblock, relate, unrelate, spec, unspec, show, move)",
    );
    assert_usage(
        &db,
        &["issue", "bogus"],
        "unknown issue subcommand \"bogus\"",
    );
    assert_usage(
        &db,
        &["issue", "add", "TAC"],
        "issue add requires <PROJECT> <title...>",
    );
    assert_usage(&db, &["issue", "show"], "issue show requires <KEY>");
    assert_usage(
        &db,
        &["issue", "show", "TAC-1", "extra"],
        "issue show accepts exactly one KEY argument",
    );
    assert_usage(
        &db,
        &["issue", "list", "TAC", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_eq!(
        fail(&db, &["issue", "add", "TAC", "x", "--priority", "9"], 1),
        "validation: issue priority must be an integer between 1 and 4, got \"9\"\n"
    );

    // `--json` is position-independent.
    let before = ok(&db, &["--json", "issue", "list"]);
    let between = ok(&db, &["issue", "--json", "list"]);
    let after = ok(&db, &["issue", "list", "--json"]);
    assert_eq!(before, between, "--json before vs between");
    assert_eq!(before, after, "--json before vs after");

    // 13. Feature relations: `--feature` on add and list, the show line, and
    //     the usage/validation/not_found errors.
    assert_eq!(
        ok(&db, &["feature", "add", "TAC", "Billing"]),
        "created feature F1 (Billing)\n"
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "Billed", "task", "--feature", "F1"],
        ),
        "created issue TAC-5 (Billed task)\n"
    );
    let linked = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-5"]));
    assert_eq!(
        linked["feature"],
        serde_json::json!({"number": 1, "title": "Billing", "status": "planned"})
    );
    assert_eq!(
        ok(
            &db,
            &["issue", "add", "TAC", "Also", "billed", "--feature", "1"]
        ),
        "created issue TAC-6 (Also billed)\n"
    );
    for flag in ["F1", "1"] {
        assert_eq!(
            ok(&db, &["issue", "list", "TAC", "--feature", flag]),
            "TAC-5\tbacklog\t3\tBilled task\t-\t-\n\
             TAC-6\tbacklog\t3\tAlso billed\t-\t-\n",
            "issue list --feature {flag}"
        );
    }
    let human = ok(&db, &["issue", "show", "TAC-5"]);
    assert!(
        human.contains("feature: F1 Billing\n"),
        "show feature line: {human:?}"
    );
    assert_usage(
        &db,
        &["issue", "list", "--feature", "1"],
        "--feature requires a project",
    );
    assert_usage(
        &db,
        &["issue", "add", "TAC", "x", "--feature", "nope"],
        "--feature expects F<n>, got \"nope\"",
    );
    assert_eq!(
        fail(&db, &["issue", "add", "TAC", "x", "--feature", "9"], 1),
        "not_found: feature F9 not found in project \"TAC\"\n"
    );
    assert_eq!(
        fail(&db, &["issue", "list", "TAC", "--feature", "9"], 1),
        "not_found: feature F9 not found in project \"TAC\"\n"
    );
    assert_eq!(
        fail(&db, &["issue", "list", "TAC", "--feature", "nope"], 1),
        "validation: feature number must be a positive integer, got \"nope\"\n"
    );
}
