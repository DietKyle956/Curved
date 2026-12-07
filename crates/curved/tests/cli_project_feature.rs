//! Binary-level contract for the `project` and `feature` surfaces.
//!
//! Every case drives the real `curved` binary against a freshly migrated
//! throwaway database with a cleared environment, so inherited `PORT`, tokens,
//! and git settings cannot change the result. Assertions pin the human table
//! shape, the JSON key order clients depend on, the delete guards, and the
//! feature numbering/filter/move rules.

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

#[tokio::test]
async fn project_and_feature_contract() {
    let db = TestDb::create("cli_project_feature")
        .await
        .expect("create test database");
    let key = format!("Z{}", std::process::id() % 1_000_000);

    // A fresh database is empty.
    assert_eq!(ok(&db, &["project", "list", "--all", "--json"]), "[]\n");

    // 1. Creating a project prints the key and name.
    assert_eq!(
        ok(&db, &["project", "add", &key, "Acceptance"]),
        format!("created project {key} (Acceptance)\n")
    );

    // 2. The list row and the nine-line show block default every field.
    assert_eq!(
        ok(&db, &["project", "list"]),
        format!("{key}\tAcceptance\tplanned\t-\t0/0\t-\tno\n")
    );
    assert_eq!(
        ok(&db, &["project", "show", &key]),
        format!(
            "{key}\tAcceptance\n\
             status\tplanned\n\
             priority\t-\n\
             start\t-\n\
             target\t-\n\
             progress\t0/0\n\
             archived\tno\n\
             summary\t\n\
             description\t\n"
        )
    );

    // 3. `--json` is position-independent and keeps the wire key order.
    let before = ok(&db, &["--json", "project", "list"]);
    let between = ok(&db, &["project", "--json", "list"]);
    let after = ok(&db, &["project", "list", "--json"]);
    assert_eq!(before, between, "--json before vs between");
    assert_eq!(before, after, "--json before vs after");

    let parsed: serde_json::Value = serde_json::from_str(&before).expect("project list is JSON");
    let projects = parsed.as_array().expect("project list is an array");
    assert_eq!(projects.len(), 1, "one project in the list");
    let project = projects[0].as_object().expect("project is an object");
    assert_eq!(
        project.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "id",
            "key",
            "name",
            "summary",
            "description",
            "status",
            "priority",
            "startDate",
            "targetDate",
            "archivedAt",
            "nextNumber",
            "createdAt",
            "updatedAt",
            "progress",
        ]
    );
    let progress = project
        .get("progress")
        .and_then(serde_json::Value::as_object)
        .expect("progress is an object");
    assert_eq!(
        progress.keys().map(String::as_str).collect::<Vec<_>>(),
        ["total", "done", "byStatus"]
    );
    let by_status = progress
        .get("byStatus")
        .and_then(serde_json::Value::as_object)
        .expect("byStatus is an object");
    assert_eq!(
        by_status.keys().map(String::as_str).collect::<Vec<_>>(),
        ["backlog", "todo", "in_progress", "in_review", "done"]
    );

    // 4. Editing sets the fields, `none` clears them, and the human form
    //    reports the key.
    let edited = ok(
        &db,
        &[
            "project",
            "edit",
            &key,
            "--name",
            "Renamed",
            "--priority",
            "2",
            "--start",
            "2026-01-05",
            "--target",
            "2026-12-31",
            "--json",
        ],
    );
    let edited: serde_json::Value = serde_json::from_str(&edited).expect("edit is JSON");
    assert_eq!(edited["name"], "Renamed");
    assert_eq!(edited["priority"], 2);
    assert_eq!(edited["startDate"], "2026-01-05");
    assert_eq!(edited["targetDate"], "2026-12-31");

    let cleared = ok(
        &db,
        &[
            "project",
            "edit",
            &key,
            "--priority",
            "none",
            "--start",
            "none",
            "--target",
            "none",
            "--json",
        ],
    );
    let cleared: serde_json::Value = serde_json::from_str(&cleared).expect("edit is JSON");
    assert!(cleared["priority"].is_null(), "priority cleared");
    assert!(cleared["startDate"].is_null(), "start cleared");
    assert!(cleared["targetDate"].is_null(), "target cleared");

    assert_eq!(
        ok(&db, &["project", "edit", &key, "--name", "Acceptance"]),
        format!("updated project {key}\n")
    );

    // 5. Archive hides the project from the default list and restore brings
    //    it back.
    assert_eq!(
        ok(&db, &["project", "archive", &key]),
        format!("archived project {key}\n")
    );
    assert_eq!(ok(&db, &["project", "list"]), "");
    let all = ok(&db, &["project", "list", "--all"]);
    assert!(all.ends_with("\tyes\n"), "archived row marks yes: {all:?}");
    assert_eq!(
        ok(&db, &["project", "restore", &key]),
        format!("restored project {key}\n")
    );

    // 6. Delete refuses to run without `--yes` and refuses data flags.
    let stderr = fail(&db, &["project", "delete", &key], 2);
    assert!(
        stderr.starts_with(
            "project delete requires --yes: it removes the project and everything it owns\n\n\
             Usage: curved <command> [options]\n"
        ),
        "missing --yes guard: {stderr:?}"
    );
    let stderr = fail(&db, &["project", "delete", &key, "--yes", "--name", "X"], 2);
    assert!(
        stderr.starts_with("project delete accepts only <KEY> and --yes\n\n"),
        "data flag guard: {stderr:?}"
    );

    // 7. Features number per project, filter by status, and enforce moves.
    assert_eq!(
        ok(&db, &["feature", "add", &key, "First", "feature"]),
        "created feature F1 (First feature)\n"
    );
    assert_eq!(
        ok(&db, &["feature", "add", &key, "Second", "feature"]),
        "created feature F2 (Second feature)\n"
    );
    assert_eq!(
        ok(&db, &["feature", "list", &key]),
        "F1\tplanned\tFirst feature\nF2\tplanned\tSecond feature\n"
    );
    assert_eq!(ok(&db, &["feature", "list", &key, "--status", "done"]), "");
    assert_eq!(
        ok(&db, &["feature", "move", &key, "1", "in_progress"]),
        "moved F1 to in_progress\n"
    );
    assert_eq!(
        ok(&db, &["feature", "move", &key, "1", "done"]),
        "moved F1 to done\n"
    );
    assert_eq!(
        fail(&db, &["feature", "move", &key, "1", "planned"], 1),
        "illegal_transition: feature F1 cannot move from \"done\" to \"planned\"\n"
    );
    assert_eq!(
        fail(&db, &["feature", "move", &key, "99", "in_progress"], 1),
        format!("not_found: feature F99 not found in project \"{key}\"\n")
    );
    let stderr = fail(&db, &["feature", "move", &key, "abc", "in_progress"], 2);
    assert!(
        stderr.starts_with("feature number must be a positive integer\n\n"),
        "junk number is a usage error: {stderr:?}"
    );
    assert_eq!(
        fail(
            &db,
            &["feature", "move", &key, "2147483648", "in_progress"],
            1
        ),
        format!("not_found: feature F2147483648 not found in project \"{key}\"\n")
    );

    // 8. Deleting takes the owned features with it, and numbering restarts
    //    when the key is recreated.
    assert_eq!(
        ok(&db, &["project", "delete", &key, "--yes", "--json"]),
        format!("{{\n  \"key\": \"{key}\"\n}}\n")
    );
    let all = ok(&db, &["project", "list", "--all", "--json"]);
    assert!(!all.contains(key.as_str()), "deleted key is gone: {all}");
    assert_eq!(
        ok(&db, &["project", "add", &key, "Acceptance"]),
        format!("created project {key} (Acceptance)\n")
    );
    assert_eq!(
        ok(&db, &["feature", "add", &key, "Again"]),
        "created feature F1 (Again)\n"
    );

    let _ = db.drop().await;
}
