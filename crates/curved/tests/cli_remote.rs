//! Binary-level contract for API-backed CLI mode (`CURVED_API_URL`).
//!
//! Every CLI process runs with a cleared environment, no `DATABASE_URL`, and a
//! loopback `curved serve` child, proving the remote path never touches
//! Postgres directly and that human and agent bearer lanes map onto the HTTP
//! API with the same command output and errors as local mode.

mod http_support;

use std::path::Path;
use std::process::{Command, Output};

use http_support::*;
use serde_json::{Value, json};

fn remote_run(
    dir: &Path,
    port: u16,
    api_suffix: &str,
    ui_token: Option<&str>,
    agent_token: Option<&str>,
    args: &[&str],
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_curved"));
    command.args(args).current_dir(dir).env_clear().env(
        "CURVED_API_URL",
        format!("http://127.0.0.1:{port}{api_suffix}"),
    );
    if let Some(token) = ui_token {
        command.env("CURVED_UI_TOKEN", token);
    }
    if let Some(token) = agent_token {
        command.env("CURVED_AGENT_TOKEN", token);
    }
    command.output().expect("run curved")
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("process output is UTF-8")
}

fn ok(output: Output) -> String {
    assert_eq!(
        output.status.code(),
        Some(0),
        "command failed: {}",
        text(&output.stderr)
    );
    assert_eq!(text(&output.stderr), "", "success wrote to stderr");
    text(&output.stdout).to_owned()
}

fn json_ok(output: Output) -> Value {
    serde_json::from_str(&ok(output)).expect("stdout is JSON")
}

fn fail(output: Output, code: i32) -> String {
    assert_eq!(output.status.code(), Some(code), "unexpected exit code");
    assert_eq!(text(&output.stdout), "", "failure wrote to stdout");
    text(&output.stderr).to_owned()
}

fn has_project(projects: &Value, key: &str) -> bool {
    projects
        .as_array()
        .expect("project list is an array")
        .iter()
        .any(|project| project["key"] == key)
}

#[tokio::test]
async fn api_backed_cli_covers_human_agent_and_token_lanes() {
    let db = fresh_db("cli_remote").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    let bob = db.seed_agent("bob").await.expect("seed bob");
    db.seed_project("TAC", "Tactics").await.expect("seed TAC");
    db.seed_issue("TAC", 1, "Ready one")
        .await
        .expect("seed TAC-1");
    db.seed_issue("TAC", 2, "Second ready")
        .await
        .expect("seed TAC-2");
    let server = Server::start(&db);
    let port = server.port();
    let dir = empty_dir("cli-remote");
    let ui = UI_TOKEN;

    // Human project lifecycle, including a PATCH that clears priority, the
    // archive/restore round trip, and the DELETE 204 adaptation.
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &[
                "project",
                "add",
                "REM",
                "Remote",
                "project",
                "--priority",
                "2"
            ],
        )),
        "created project REM (Remote project)\n"
    );
    let edited = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["project", "edit", "REM", "--priority", "none", "--json"],
    ));
    assert_eq!(edited["key"], "REM");
    assert_eq!(edited["priority"], Value::Null);

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["project", "archive", "REM"],
        )),
        "archived project REM\n"
    );
    let active = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["project", "list", "--json"],
    ));
    assert!(!has_project(&active, "REM"), "archived project is hidden");
    let all = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["project", "list", "--all", "--json"],
    ));
    assert!(has_project(&all, "REM"), "--all includes archived projects");

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["project", "restore", "REM"],
        )),
        "restored project REM\n"
    );

    // `CURVED_API_URL` may already end in `/api` (with or without a slash).
    let with_api = json_ok(remote_run(
        &dir,
        port,
        "/api/",
        Some(ui),
        None,
        &["--json", "project", "list"],
    ));
    assert!(has_project(&with_api, "REM"));

    // Features: create, list, move, and filter issues by the F-prefixed number.
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["feature", "add", "REM", "Remote", "feature"],
        )),
        "created feature F1 (Remote feature)\n"
    );
    let features = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["feature", "list", "REM", "--json"],
    ));
    assert_eq!(features.as_array().expect("features array").len(), 1);
    assert_eq!(features[0]["number"], 1);
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["feature", "move", "REM", "1", "in_progress"],
        )),
        "moved F1 to in_progress\n"
    );

    let created = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &[
            "issue",
            "add",
            "REM",
            "Remote",
            "issue",
            "--status",
            "todo",
            "--feature",
            "F1",
            "--json",
        ],
    ));
    assert_eq!(created["key"], "REM-1");
    assert_eq!(created["status"], "todo");
    let filtered = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "list", "REM", "--feature", "F1", "--json"],
    ));
    assert_eq!(filtered.as_array().expect("issues array").len(), 1);
    assert_eq!(filtered[0]["key"], "REM-1");

    let edited_issue = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "edit", "REM-1", "--priority", "2", "--json"],
    ));
    assert_eq!(edited_issue["priority"], 2);

    let labeled = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "label", "REM-1", "beta", "alpha", "--json"],
    ));
    assert_eq!(labeled["labels"], json!(["alpha", "beta"]));

    let comment = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "comment", "REM-1", "human", "note", "--json"],
    ));
    assert_eq!(comment["kind"], "comment");
    assert_eq!(comment["actorType"], "human");
    assert_eq!(comment["body"], "human note");

    let spec = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "spec", "REM-1", "--json"],
    ));
    assert_eq!(spec["isSpec"], true);
    let unspec = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "unspec", "REM-1", "--json"],
    ));
    assert_eq!(unspec["isSpec"], false);

    // An agent-created issue uses the agent bearer and the same POST route.
    let agent_issue = json_ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &[
            "issue",
            "add",
            "REM",
            "Agent issue",
            "--status",
            "todo",
            "--as-agent",
            "--json",
        ],
    ));
    assert_eq!(agent_issue["key"], "REM-2");

    // Parent edits travel through PATCH: set, guard failures leave the stored
    // parent untouched, omit keeps it, and `none` clears it.
    let parented = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "edit", "REM-2", "--parent", "REM-001", "--json"],
    ));
    assert_eq!(parented["key"], "REM-2");
    assert_eq!(parented["parentKey"], "REM-1");
    assert_eq!(parented["parentId"], created["id"]);
    let persisted = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "show", "REM-2", "--json"],
    ));
    assert_eq!(persisted["parentKey"], "REM-1");
    assert_eq!(persisted["parentId"], created["id"]);

    // A cross-project parent and a cycle are service guard failures with no
    // write.
    assert_eq!(
        fail(
            remote_run(
                &dir,
                port,
                "",
                Some(ui),
                None,
                &["issue", "edit", "REM-2", "--parent", "TAC-1"],
            ),
            1,
        ),
        "validation: parent issue \"TAC-1\" is in project \"TAC\", not \"REM\"\n"
    );
    assert_eq!(
        fail(
            remote_run(
                &dir,
                port,
                "",
                Some(ui),
                None,
                &["issue", "edit", "REM-1", "--parent", "REM-2"],
            ),
            1,
        ),
        "validation: parent issue \"REM-2\" is a descendant of issue \"REM-1\"\n"
    );
    let guarded = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "show", "REM-2", "--json"],
    ));
    assert_eq!(guarded["parentKey"], "REM-1");
    let guarded_parent = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "show", "REM-1", "--json"],
    ));
    assert!(guarded_parent["parentKey"].is_null());
    assert_eq!(
        guarded["events"].as_array().expect("events array").len(),
        1,
        "parent edits append no event"
    );

    // Omitting --parent leaves the current parent alone.
    let omitted = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &[
            "issue",
            "edit",
            "REM-2",
            "--title",
            "Agent issue renamed",
            "--json",
        ],
    ));
    assert_eq!(omitted["parentKey"], "REM-1");

    // `none` sends JSON null and clears the stored parent.
    let cleared = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "edit", "REM-2", "--parent", "none", "--json"],
    ));
    assert!(cleared["parentKey"].is_null());
    assert!(cleared["parentId"].is_null());
    let cleared_show = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["issue", "show", "REM-2", "--json"],
    ));
    assert!(cleared_show["parentKey"].is_null());
    assert!(cleared_show["parentId"].is_null());

    // Agent queue flow on TAC: ready, claim, show, review, busy fence, release,
    // block, and unblock.
    let ready = json_ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &["ready", "TAC", "--json"],
    ));
    let ready_keys: Vec<&str> = ready["ready"]
        .as_array()
        .expect("ready array")
        .iter()
        .map(|issue| issue["key"].as_str().expect("key"))
        .collect();
    assert_eq!(ready_keys, ["TAC-1", "TAC-2"]);
    assert_eq!(ready["busy"], json!([]));

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            None,
            Some(&alice),
            &["claim", "TAC"],
        )),
        "claimed TAC-1\n"
    );
    assert_eq!(
        db.issue_state("TAC-1").await.expect("TAC-1 state"),
        ("in_progress".to_owned(), Some("alice".to_owned()))
    );

    let shown = json_ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &["issue", "show", "TAC-1", "--as-agent", "--json"],
    ));
    assert_eq!(shown["key"], "TAC-1");
    assert_eq!(shown["status"], "in_progress");
    assert_eq!(shown["claimedBy"], "alice");
    assert!(shown["events"].is_array(), "show flattens events");
    assert!(shown["children"].is_array(), "show flattens children");

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            None,
            Some(&alice),
            &["review", "TAC-1", "Remote", "review"],
        )),
        "submitted TAC-1 for review\n"
    );
    assert_eq!(
        db.last_event("TAC-1").await.expect("review event"),
        (
            "review_submitted".to_owned(),
            "agent".to_owned(),
            Some("in_progress".to_owned()),
            Some("in_review".to_owned()),
            Some("Remote review".to_owned()),
        )
    );

    let busy = fail(
        remote_run(&dir, port, "", None, Some(&alice), &["claim", "TAC"]),
        1,
    );
    assert!(
        busy.starts_with("agent_busy: "),
        "unexpected busy error: {busy:?}"
    );

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            None,
            Some(&bob),
            &["claim", "TAC"],
        )),
        "claimed TAC-2\n"
    );
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            None,
            Some(&bob),
            &["release", "TAC-2"],
        )),
        "released TAC-2\n"
    );
    assert_eq!(
        db.issue_state("TAC-2").await.expect("TAC-2 released"),
        ("todo".to_owned(), None)
    );

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            None,
            Some(&bob),
            &["claim", "TAC"],
        )),
        "claimed TAC-2\n"
    );
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            None,
            Some(&bob),
            &["issue", "block", "TAC-2", "waiting", "for", "deps"],
        )),
        "blocked TAC-2\n"
    );
    assert_eq!(
        db.issue_state("TAC-2").await.expect("TAC-2 blocked"),
        ("todo".to_owned(), None)
    );
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["issue", "unblock", "TAC-2"],
        )),
        "unblocked TAC-2\n"
    );

    // Agent comments, explicit identity verification, and relations.
    let agent_comment = json_ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &[
            "issue",
            "comment",
            "TAC-1",
            "agent",
            "note",
            "--as-agent",
            "--json",
        ],
    ));
    assert_eq!(agent_comment["kind"], "comment");
    assert_eq!(agent_comment["actorType"], "agent");
    assert_eq!(agent_comment["body"], "agent note");

    let named_comment = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        Some(&alice),
        &[
            "issue", "comment", "TAC-1", "named", "note", "--actor", "agent", "--agent", "alice",
            "--json",
        ],
    ));
    assert_eq!(named_comment["actorType"], "agent");
    assert_eq!(named_comment["body"], "named note");

    let mismatch = fail(
        remote_run(
            &dir,
            port,
            "",
            Some(ui),
            Some(&bob),
            &[
                "issue", "comment", "TAC-1", "bad", "--actor", "agent", "--agent", "alice",
            ],
        ),
        1,
    );
    assert_eq!(
        mismatch,
        "not_authenticated: CURVED_AGENT_TOKEN authenticates as \"bob\", not agent \"alice\"\n"
    );

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            None,
            Some(&alice),
            &["issue", "relate", "TAC-2", "TAC-1", "--as-agent"],
        )),
        "added relation: TAC-1 blocks TAC-2\n"
    );
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["issue", "unrelate", "TAC-2", "TAC-1"],
        )),
        "removed relation: TAC-1 blocks TAC-2\n"
    );

    // git-branch reads through the API with either bearer lane.
    let human_branch = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["--json", "git-branch", "TAC-1"],
    ));
    assert_eq!(human_branch["key"], "TAC-1");
    assert!(
        human_branch["branch"]
            .as_str()
            .expect("branch string")
            .starts_with("TAC-1-")
    );
    let agent_branch = ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &["git-branch", "TAC-2"],
    ));
    assert!(
        agent_branch.starts_with("TAC-2-"),
        "agent lane git-branch output: {agent_branch:?}"
    );

    // Missing credentials and local-only operations fail cleanly before any DB
    // or API mutation.
    assert_eq!(
        fail(
            remote_run(&dir, port, "", None, Some(&alice), &["project", "list"]),
            1,
        ),
        "not_authenticated: no UI token: set CURVED_UI_TOKEN to use human commands with CURVED_API_URL\n"
    );
    assert_eq!(
        fail(remote_run(&dir, port, "", Some(ui), None, &["ready"]), 1,),
        "not_authenticated: no agent token: create an agent with \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token\n"
    );
    let local_only = fail(
        remote_run(
            &dir,
            port,
            "",
            Some(ui),
            Some(&alice),
            &["agent", "add", "remote-new"],
        ),
        1,
    );
    assert!(
        local_only.contains("agent add is local-only"),
        "unexpected agent add error: {local_only:?}"
    );
    assert_eq!(db.agent_count().await.expect("agent count"), 2);

    // HTTP error envelopes become the same `<code>: <message>` service errors.
    assert_eq!(
        fail(
            remote_run(&dir, port, "", Some(ui), None, &["issue", "show", "NOPE-1"]),
            1,
        ),
        "not_found: issue \"NOPE-1\" not found\n"
    );

    // Project delete treats the 204 as success and removes the whole project.
    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["project", "delete", "REM", "--yes"],
        )),
        "deleted project REM\n"
    );
    assert_eq!(
        fail(
            remote_run(&dir, port, "", Some(ui), None, &["project", "show", "REM"]),
            1,
        ),
        "not_found: project \"REM\" not found\n"
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn api_backed_cli_project_and_feature_reads_accept_agent_and_human_bearers() {
    let db = fresh_db("cli_remote_reads").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    db.seed_project("TAC", "Tactics").await.expect("seed TAC");
    let server = Server::start(&db);
    let port = server.port();
    let dir = empty_dir("cli-remote-reads");
    let ui = UI_TOKEN;

    assert_eq!(
        ok(remote_run(
            &dir,
            port,
            "",
            Some(ui),
            None,
            &["feature", "add", "TAC", "Billing"],
        )),
        "created feature F1 (Billing)\n"
    );

    // `--as-agent` selects the agent bearer for the project and feature reads.
    let agent_projects = json_ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &["project", "list", "--as-agent", "--json"],
    ));
    assert!(has_project(&agent_projects, "TAC"));
    let agent_project = json_ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &["project", "show", "TAC", "--as-agent", "--json"],
    ));
    assert_eq!(agent_project["key"], "TAC");
    let agent_features = json_ok(remote_run(
        &dir,
        port,
        "",
        None,
        Some(&alice),
        &["feature", "list", "TAC", "--as-agent", "--json"],
    ));
    assert_eq!(agent_features.as_array().expect("features array").len(), 1);
    assert_eq!(agent_features[0]["number"], 1);

    // Without `--as-agent`, the human UI token still drives the same reads.
    let human_projects = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["project", "list", "--json"],
    ));
    assert!(has_project(&human_projects, "TAC"));
    let human_project = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["project", "show", "TAC", "--json"],
    ));
    assert_eq!(human_project["key"], "TAC");
    let human_features = json_ok(remote_run(
        &dir,
        port,
        "",
        Some(ui),
        None,
        &["feature", "list", "TAC", "--json"],
    ));
    assert_eq!(human_features.as_array().expect("features array").len(), 1);
    assert_eq!(human_features[0]["number"], 1);

    drop(server);
    db.drop().await.expect("drop test database");
}
