//! Binary-level contract for `issue edit`.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited `PORT`, tokens,
//! and git settings cannot change the result. Assertions pin the human
//! confirmation line, canonical keys, the JSON key order, the no-field and
//! priority validation messages, the human-only actor rule, the usage
//! failures, and the fact that field edits append no timeline event.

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
async fn issue_edit_contract() {
    let db = TestDb::create("cli_issue_write_edit")
        .await
        .expect("create test database");

    assert_eq!(
        ok(&db, &["project", "add", "TAC", "Tac"]),
        "created project TAC (Tac)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "First", "issue"]),
        "created issue TAC-1 (First issue)\n"
    );
    assert_eq!(
        ok(&db, &["issue", "add", "TAC", "Second", "issue"]),
        "created issue TAC-2 (Second issue)\n"
    );
    assert_eq!(
        ok(&db, &["feature", "add", "TAC", "Billing"]),
        "created feature F1 (Billing)\n"
    );
    assert_eq!(
        ok(&db, &["feature", "add", "TAC", "Search"]),
        "created feature F2 (Search)\n"
    );

    // 1. Usage failures: the parser rejects unknowns and arity mistakes before
    //    the service runs.
    assert_usage(&db, &["issue", "edit"], "issue edit requires <KEY>");
    assert_usage(
        &db,
        &["issue", "edit", "TAC-1", "TAC-2", "--title", "X"],
        "issue edit accepts exactly one KEY argument",
    );
    assert_usage(
        &db,
        &["issue", "edit", "TAC-1", "--bogus"],
        "unknown option \"--bogus\"",
    );
    assert_usage(
        &db,
        &["issue", "edit", "TAC-1", "--title"],
        "--title requires a value",
    );

    // 2. No field flag reaches the service, which rejects an empty edit.
    assert_eq!(
        fail(&db, &["issue", "edit", "TAC-1"], 1),
        "validation: at least one of title, description, priority, spec, feature, or parent is required\n"
    );

    // 3. Priority is converted like `Number()` and then range checked, so the
    //    error prints the converted value.
    assert_eq!(
        fail(&db, &["issue", "edit", "TAC-1", "--priority", "1.5"], 1),
        "validation: issue priority must be an integer between 1 and 4, got \"1.5\"\n"
    );
    assert_eq!(
        fail(&db, &["issue", "edit", "TAC-1", "--priority", "9"], 1),
        "validation: issue priority must be an integer between 1 and 4, got \"9\"\n"
    );
    // An out-of-range integer reaches the service, so Node's check order holds:
    // the actor refusal wins over the priority range error.
    assert_eq!(
        fail(
            &db,
            &[
                "issue",
                "edit",
                "TAC-1",
                "--priority",
                "9",
                "--actor",
                "agent",
                "--agent",
                "bot",
            ],
            1,
        ),
        "forbidden_transition: actor \"agent\" may not edit issue \"TAC-1\"\n"
    );
    // JavaScript switches to exponential notation above 1e21 and adds the
    // explicit plus sign; the unwrapped value cannot reach the wire type.
    assert_eq!(
        fail(&db, &["issue", "edit", "TAC-1", "--priority", "1e21"], 1),
        "validation: issue priority must be an integer between 1 and 4, got \"1e+21\"\n"
    );

    // 4. Edits are human only; the raw actor/agent flags reach the service and
    //    are refused there regardless of the credentials in the environment.
    assert_eq!(
        fail(
            &db,
            &[
                "issue", "edit", "TAC-1", "--actor", "agent", "--agent", "bot",
            ],
            1,
        ),
        "forbidden_transition: actor \"agent\" may not edit issue \"TAC-1\"\n"
    );

    // 5. A title edit reports the canonical key even when given padded.
    assert_eq!(
        ok(&db, &["issue", "edit", "TAC-001", "--title", "Renamed"]),
        "updated issue TAC-1\n"
    );
    let edited = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(edited["key"], "TAC-1");
    assert_eq!(edited["title"], "Renamed");

    // 6. A description edit is visible on the show surface.
    assert_eq!(
        ok(
            &db,
            &["issue", "edit", "TAC-1", "--description", "New body"],
        ),
        "updated issue TAC-1\n"
    );
    let edited = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(edited["description"], "New body");

    // 7. A priority edit accepts hex like `Number()` did and is visible.
    assert_eq!(
        ok(&db, &["issue", "edit", "TAC-1", "--priority", "0x2"]),
        "updated issue TAC-1\n"
    );
    let edited = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(edited["priority"], 2);

    // 8. Repeated flags: the last occurrence wins; flags may follow the KEY.
    assert_eq!(
        ok(
            &db,
            &[
                "issue", "edit", "--title", "Ignored", "TAC-2", "--title", "Chosen"
            ],
        ),
        "updated issue TAC-2\n"
    );
    let second = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-2"]));
    assert_eq!(second["title"], "Chosen");

    // 9. JSON edit output is the Issue itself, in the pinned wire key order.
    let edit_json = ok(
        &db,
        &["--json", "issue", "edit", "TAC-2", "--priority", "4"],
    );
    let edited = parse_json(&edit_json);
    assert_eq!(object_keys(&edited), ISSUE_KEYS, "issue wire key order");
    assert_eq!(edited["key"], "TAC-2");
    assert_eq!(edited["title"], "Chosen");
    assert_eq!(edited["priority"], 4);

    // 10. Field edits are not history: still one `created` event, and the
    //     human show block keeps a single timeline row.
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    let events = shown["events"].as_array().expect("events is an array");
    assert_eq!(events.len(), 1, "field edits append no event");
    assert_eq!(events[0]["kind"], "created");
    let human = ok(&db, &["issue", "show", "TAC-1"]);
    let lines: Vec<&str> = human.lines().collect();
    assert_eq!(lines.len(), 18, "show block line count: {human:?}");
    assert_eq!(lines[16], "timeline:");
    assert_eq!(lines[17].split('\t').next(), Some("1"));
    assert_eq!(lines[4], "title: Renamed");
    assert_eq!(lines[5], "description: New body");
    assert_eq!(lines[3], "priority: 2");

    // 11. Unknown keys still fail after a successful parse.
    assert_eq!(
        fail(&db, &["issue", "edit", "TAC-009", "--title", "X"], 1),
        "not_found: issue \"TAC-9\" not found\n"
    );

    // 12. Feature edits: set, repeat as a no-op, change, clear, and errors.
    assert_eq!(
        ok(&db, &["issue", "edit", "TAC-1", "--feature", "F1"]),
        "updated issue TAC-1\n"
    );
    let linked = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        linked["feature"],
        serde_json::json!({"number": 1, "title": "Billing", "status": "planned"})
    );
    let events = linked["events"].as_array().expect("events is an array");
    assert_eq!(events.len(), 2, "a feature edit appends one event");
    assert_eq!(events[1]["kind"], "feature");
    assert_eq!(events[1]["body"], "linked to F1");
    let human = ok(&db, &["issue", "show", "TAC-1"]);
    assert!(
        human.contains("feature: F1 Billing\n"),
        "show feature line: {human:?}"
    );

    // The same relation is a no-op: no event and no change.
    assert_eq!(
        ok(&db, &["issue", "edit", "TAC-1", "--feature", "1"]),
        "updated issue TAC-1\n"
    );
    let unchanged = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(
        unchanged["events"]
            .as_array()
            .expect("events is an array")
            .len(),
        2,
        "the same feature appends no event"
    );

    // Setting another feature records the new link.
    assert_eq!(
        ok(&db, &["issue", "edit", "TAC-1", "--feature", "F2"]),
        "updated issue TAC-1\n"
    );
    let changed = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert_eq!(changed["feature"]["number"], 2);
    assert_eq!(changed["feature"]["title"], "Search");
    let events = changed["events"].as_array().expect("events is an array");
    assert_eq!(events.len(), 3);
    assert_eq!(events[2]["body"], "linked to F2");

    // `none` clears the link and records `unlinked`.
    assert_eq!(
        ok(&db, &["issue", "edit", "TAC-1", "--feature", "none"]),
        "updated issue TAC-1\n"
    );
    let cleared = parse_json(&ok(&db, &["--json", "issue", "show", "TAC-1"]));
    assert!(cleared.get("feature").is_none(), "the link is cleared");
    let events = cleared["events"].as_array().expect("events is an array");
    assert_eq!(events.len(), 4);
    assert_eq!(events[3]["body"], "unlinked");

    // Malformed references are usage errors; out-of-range and unknown
    // features are service failures.
    assert_usage(
        &db,
        &["issue", "edit", "TAC-1", "--feature", "nope"],
        "--feature expects F<n>, got \"nope\"",
    );
    assert_eq!(
        fail(&db, &["issue", "edit", "TAC-1", "--feature", "0"], 1),
        "validation: feature number must be a positive integer, got \"0\"\n"
    );
    assert_eq!(
        fail(&db, &["issue", "edit", "TAC-1", "--feature", "9"], 1),
        "not_found: feature F9 not found in project \"TAC\"\n"
    );

    // 13. Parent edits: set with a canonicalized key, omit, clear with none,
    //     reject bad keys and hierarchy guards without writing, and append no
    //     event.
    assert_usage(
        &db,
        &["issue", "edit", "TAC-1", "--parent"],
        "--parent requires a value",
    );
    let parent_a = parse_json(&ok(&db, &["--json", "issue", "add", "TAC", "Parent", "A"]));
    let parent_b = parse_json(&ok(&db, &["--json", "issue", "add", "TAC", "Parent", "B"]));
    let mover = parse_json(&ok(
        &db,
        &["--json", "issue", "add", "TAC", "Mover", "task"],
    ));
    assert_eq!(
        ok(&db, &["project", "add", "OTH", "Other"]),
        "created project OTH (Other)\n"
    );
    let other_issue = parse_json(&ok(
        &db,
        &["--json", "issue", "add", "OTH", "Other", "issue"],
    ));
    let done_spec = parse_json(&ok(
        &db,
        &["--json", "issue", "add", "TAC", "Sealed", "spec", "--spec"],
    ));
    let parent_a_key = parent_a["key"].as_str().expect("parent A key").to_owned();
    let parent_b_key = parent_b["key"].as_str().expect("parent B key").to_owned();
    let mover_key = mover["key"].as_str().expect("mover key").to_owned();
    let other_key = other_issue["key"].as_str().expect("other key").to_owned();
    let done_spec_key = done_spec["key"].as_str().expect("spec key").to_owned();
    ok(&db, &["issue", "move", &done_spec_key, "in_progress"]);
    ok(&db, &["issue", "move", &done_spec_key, "done"]);

    let padded_parent = format!(
        "TAC-{:03}",
        parent_a["number"].as_i64().expect("parent A number")
    );
    let set = parse_json(&ok(
        &db,
        &[
            "issue",
            "edit",
            &mover_key,
            "--parent",
            &padded_parent,
            "--json",
        ],
    ));
    assert_eq!(set["parentKey"], parent_a_key);
    assert_eq!(set["parentId"], parent_a["id"]);

    // Omitting --parent leaves the stored parent alone.
    let retitled = parse_json(&ok(
        &db,
        &["issue", "edit", &mover_key, "--title", "Mover", "--json"],
    ));
    assert_eq!(retitled["parentKey"], parent_a_key);

    // The last --parent occurrence wins; the earlier raw value never reaches
    // the service.
    let changed = parse_json(&ok(
        &db,
        &[
            "issue",
            "edit",
            &mover_key,
            "--parent",
            "TAC-999",
            "--parent",
            &parent_b_key,
            "--json",
        ],
    ));
    assert_eq!(changed["parentKey"], parent_b_key);
    assert_eq!(changed["parentId"], parent_b["id"]);

    // `none` clears the parent.
    let cleared = parse_json(&ok(
        &db,
        &["issue", "edit", &mover_key, "--parent", "none", "--json"],
    ));
    assert!(cleared["parentKey"].is_null());
    assert!(cleared["parentId"].is_null());
    let shown = parse_json(&ok(&db, &["--json", "issue", "show", &mover_key]));
    assert!(shown["parentKey"].is_null());
    assert!(shown["parentId"].is_null());

    // Put a parent back before checking the failure paths stay no-writes.
    ok(
        &db,
        &["issue", "edit", &mover_key, "--parent", &parent_a_key],
    );
    let descendant = parse_json(&ok(
        &db,
        &[
            "--json",
            "issue",
            "add",
            "TAC",
            "Descendant",
            "--parent",
            &mover_key,
        ],
    ));
    let descendant_key = descendant["key"].as_str().expect("descendant key");
    let mover_events = parse_json(&ok(&db, &["--json", "issue", "show", &mover_key]));
    assert_eq!(
        mover_events["events"]
            .as_array()
            .expect("events is an array")
            .len(),
        1,
        "parent edits append no event"
    );

    assert_eq!(
        fail(&db, &["issue", "edit", &mover_key, "--parent", "nope"], 1,),
        "validation: issue key \"nope\" must match ^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$\n"
    );
    assert_eq!(
        fail(
            &db,
            &["issue", "edit", &mover_key, "--parent", "TAC-999"],
            1,
        ),
        "not_found: parent issue \"TAC-999\" not found\n"
    );
    assert_eq!(
        fail(
            &db,
            &["issue", "edit", &mover_key, "--parent", &other_key],
            1,
        ),
        format!("validation: parent issue \"{other_key}\" is in project \"OTH\", not \"TAC\"\n")
    );
    assert_eq!(
        fail(
            &db,
            &["issue", "edit", &mover_key, "--parent", &mover_key],
            1,
        ),
        format!("validation: issue \"{mover_key}\" cannot be its own parent\n")
    );
    assert_eq!(
        fail(
            &db,
            &["issue", "edit", &parent_a_key, "--parent", descendant_key],
            1,
        ),
        format!(
            "validation: parent issue \"{descendant_key}\" is a descendant of issue \"{parent_a_key}\"\n"
        )
    );
    assert_eq!(
        fail(
            &db,
            &["issue", "edit", &mover_key, "--parent", &done_spec_key],
            1,
        ),
        format!("validation: cannot add a child to spec \"{done_spec_key}\" while it is done\n")
    );
    assert_eq!(
        fail(
            &db,
            &[
                "issue",
                "edit",
                &mover_key,
                "--parent",
                &parent_b_key,
                "--actor",
                "agent",
                "--agent",
                "bot",
            ],
            1,
        ),
        format!("forbidden_transition: actor \"agent\" may not edit issue \"{mover_key}\"\n")
    );

    // None of the failed edits wrote anything or appended an event.
    let unchanged = parse_json(&ok(&db, &["--json", "issue", "show", &mover_key]));
    assert_eq!(unchanged["parentKey"], parent_a_key);
    assert_eq!(unchanged["parentId"], parent_a["id"]);
    assert_eq!(unchanged["title"], "Mover");
    assert_eq!(
        unchanged["events"]
            .as_array()
            .expect("events is an array")
            .len(),
        1,
        "failed parent edits append no event"
    );
    let untouched_parent = parse_json(&ok(&db, &["--json", "issue", "show", &parent_a_key]));
    assert!(untouched_parent["parentKey"].is_null());
}
