//! Binary-level contract for the four `/api/issues` writes that leave Node:
//! create (`POST /api/issues`), patch (`PATCH /api/issues/:key`), label
//! replacement (`POST /api/issues/:key/labels`), and unblock
//! (`POST /api/issues/:key/unblock`).
//!
//! Every case drives the real `curved serve` child over a raw loopback socket
//! against a freshly migrated throwaway database, exactly like
//! `http_project_writes.rs`, so the assertions pin the bytes a browser sees:
//! the issue envelope, the per-reader `allowedTransitions`, the timeline event
//! count and body, label normalization, and Node's exact validation messages.
//!
//! Timestamps are normalized to `<timestamp>` by [`assert_json`], the same way
//! the parity harness treats Node's ISO strings.

mod http_support;

use http_support::*;
use serde_json::{Value, json};

/// One issue as the routes serialize it under `{"issue": ...}`.
///
/// The tests only create issues in `TAC` (project id 1), so the project and
/// claim fields stay fixed. `allowedTransitions` depends on who reads the
/// issue, which is why every call site passes it explicitly.
#[allow(clippy::too_many_arguments)]
fn issue_json(
    id: i32,
    key: &str,
    number: i32,
    title: &str,
    description: &str,
    status: &str,
    is_spec: bool,
    allowed: &[&str],
    priority: i64,
    parent: Option<(i32, &str)>,
    blocked_reason: Option<&str>,
    labels: &[&str],
) -> Value {
    let (parent_id, parent_key) = match parent {
        Some((parent_id, parent_key)) => (json!(parent_id), json!(parent_key)),
        None => (Value::Null, Value::Null),
    };
    json!({
        "id": id,
        "key": key,
        "projectId": 1,
        "projectKey": "TAC",
        "number": number,
        "title": title,
        "description": description,
        "status": status,
        "isSpec": is_spec,
        "allowedTransitions": allowed,
        "priority": priority,
        "parentId": parent_id,
        "parentKey": parent_key,
        "blockedReason": blocked_reason,
        "claimedBy": null,
        "labels": labels,
        "relations": {"blocks": [], "blockedBy": []},
        "createdAt": "<timestamp>",
        "updatedAt": "<timestamp>"
    })
}

/// Sets the `feature` link on an expected issue, mirroring the payload's
/// `IssueFeature` shape (`{number, title, status}`) and its position after
/// `relations`.
fn with_feature(issue: Value, number: i32, title: &str, status: &str) -> Value {
    let Value::Object(issue) = issue else {
        panic!("expected an issue object");
    };
    let mut linked = serde_json::Map::new();
    for (key, value) in issue {
        if key == "createdAt" {
            linked.insert(
                "feature".to_owned(),
                json!({"number": number, "title": title, "status": status}),
            );
        }
        linked.insert(key, value);
    }
    Value::Object(linked)
}

/// One timeline event; `body` is the raw JSON string stored on the row.
fn event_json(
    id: i64,
    issue_id: i32,
    kind: &str,
    actor_type: &str,
    from_status: Option<&str>,
    to_status: Option<&str>,
    body: Option<&str>,
) -> Value {
    json!({
        "id": id,
        "issueId": issue_id,
        "kind": kind,
        "actorType": actor_type,
        "fromStatus": from_status,
        "toStatus": to_status,
        "body": body,
        "createdAt": "<timestamp>"
    })
}

#[tokio::test]
async fn create_defaults_agent_tokens_and_spec_rules() {
    let db = fresh_db("http_issue_writes_create").await;
    db.seed_project("TAC", "Tactics")
        .await
        .expect("seed project TAC");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");

    // Node's collection branch matches `POST` and then resolves the actor
    // (`app.ts:614-616`), so a missing credential is a 401 even though the
    // route exists.
    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues",
            None,
            Some(r#"{"project":"TAC","title":"Anonymous"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    // The required string is the route's field helper
    // (`app.ts:620`, `stringField`).
    assert_json(
        &human_call(&server, "POST", "/api/issues", r#"{"project":"TAC"}"#),
        400,
        &validation("\"title\" must be a string"),
    );

    // Only project and title: backlog, the default priority 3, an empty
    // description and label set, and a human's sole backlog edge
    // (issues.ts:39-70, read_model.rs:26-34).
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"First issue"}"#,
        ),
        201,
        &json!({"issue": issue_json(
            1,
            "TAC-1",
            1,
            "First issue",
            "",
            "backlog",
            false,
            &["todo"],
            3,
            None,
            None,
            &[],
        )}),
    );

    // Exactly one `created` event records the starting status.
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "First issue", "", "backlog", false, &["todo"], 3, None, None, &[],
            ),
            "events": [event_json(1, 1, "created", "human", None, Some("backlog"), None)],
            "children": []
        }),
    );

    // An agent token may create an ordinary issue; the create response is
    // projected through the creating actor, who has no backlog edge.
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Agent issue"}"#,
        ),
        201,
        &json!({"issue": issue_json(
            2,
            "TAC-2",
            2,
            "Agent issue",
            "",
            "backlog",
            false,
            &[],
            3,
            None,
            None,
            &[],
        )}),
    );
    // Read back as a human, the same issue exposes the human backlog edge and
    // the event records the agent actor.
    assert_json(
        &server.call("GET", "/api/issues/TAC-2", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                2, "TAC-2", 2, "Agent issue", "", "backlog", false, &["todo"], 3, None, None, &[],
            ),
            "events": [event_json(2, 2, "created", "agent", None, Some("backlog"), None)],
            "children": []
        }),
    );

    // A spec defaults to todo and is human-only (`issues.ts:51-66`).
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Spec work","spec":true}"#,
        ),
        201,
        &json!({"issue": issue_json(
            3,
            "TAC-3",
            3,
            "Spec work",
            "",
            "todo",
            true,
            &["in_progress"],
            3,
            None,
            None,
            &[],
        )}),
    );
    // An explicit `status: "todo"` is accepted for a spec.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Spec explicit","spec":true,"status":"todo"}"#,
        ),
        201,
        &json!({"issue": issue_json(
            4,
            "TAC-4",
            4,
            "Spec explicit",
            "",
            "todo",
            true,
            &["in_progress"],
            3,
            None,
            None,
            &[],
        )}),
    );
    // Any other starting status conflicts with the spec graph.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Spec backlog","spec":true,"status":"backlog"}"#,
        ),
        400,
        &validation("a spec issue must start in \"todo\", not \"backlog\""),
    );
    // Agents cannot create a spec at all.
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Spec agent","spec":true}"#,
        ),
        403,
        &forbidden("actor \"agent\" may not create a spec issue"),
    );

    // An explicit status on a regular issue is stored as given.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Todo work","status":"todo"}"#,
        ),
        201,
        &json!({"issue": issue_json(
            5,
            "TAC-5",
            5,
            "Todo work",
            "",
            "todo",
            false,
            &["backlog", "in_progress"],
            3,
            None,
            None,
            &[],
        )}),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_parent_must_exist_and_share_the_project() {
    let db = fresh_db("http_issue_writes_parent").await;
    db.execute(
        "insert into projects (key, name, next_number) values\n\
         ('TAC', 'Tactics', 2),\n\
         ('OPS', 'Operations', 1);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values (1, 1, 'TAC-1', 'Parent work', 'backlog', 3);",
    )
    .await
    .expect("seed two projects and a parent issue");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // A same-project parent sets both id and key on the child.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Child","parent":"TAC-1"}"#,
        ),
        201,
        &json!({"issue": issue_json(
            2,
            "TAC-2",
            2,
            "Child",
            "",
            "backlog",
            false,
            &["todo"],
            3,
            Some((1, "TAC-1")),
            None,
            &[],
        )}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "Parent work", "", "backlog", false, &["todo"], 3, None, None, &[],
            ),
            "events": [],
            "children": [{"key": "TAC-2", "title": "Child", "status": "backlog"}]
        }),
    );

    // An unknown parent is the use case's `not_found` (`issues.ts:76-81`).
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"Orphan","parent":"TAC-99"}"#,
        ),
        404,
        &not_found("parent issue \"TAC-99\" not found"),
    );
    // A parent in another project is rejected with both keys in the message.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"OPS","title":"Cross","parent":"TAC-1"}"#,
        ),
        400,
        &validation("parent issue \"TAC-1\" is in project \"TAC\", not \"OPS\""),
    );
    // When the named project itself does not exist, that is the reported
    // failure instead (`issues.ts:82-89`).
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"ZZZ","title":"Missing","parent":"TAC-1"}"#,
        ),
        404,
        &not_found("project \"ZZZ\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn patch_edits_fields_without_timeline_noise() {
    let db = fresh_db("http_issue_writes_patch").await;
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 2);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values (1, 1, 'TAC-1', 'Seed work', 'todo', 3);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed the project, issue, and created event");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");

    // The detail resolves auth before the method switch (`app.ts:629-633`), so
    // a missing credential is a 401 and an agent is refused before the body.
    assert_json(
        &send(
            &server,
            "PATCH",
            "/api/issues/TAC-1",
            None,
            Some(r#"{"title":"Anonymous"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "PATCH",
            "/api/issues/TAC-1",
            r#"{"title":"Agent edit"}"#,
        ),
        403,
        &forbidden("this action is restricted to humans"),
    );

    // The route rejects any `project` member, including null, before the use
    // case reads the rest (`app.ts:637-642`).
    for body in [r#"{"project":"TAC"}"#, r#"{"project":null}"#] {
        assert_json(
            &human_call(&server, "PATCH", "/api/issues/TAC-1", body),
            400,
            &validation("an issue's project cannot change"),
        );
    }

    // An empty patch is the use case's own validation, after the key check
    // (`issues.ts:267-277`).
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", "{}"),
        400,
        &validation(
            "at least one of title, description, priority, spec, feature, or parent is required",
        ),
    );

    // Present non-strings, including null for a non-nullable field, are the
    // route's type errors.
    for (body, message) in [
        (r#"{"title":null}"#, "\"title\" must be a string"),
        (r#"{"priority":"high"}"#, "\"priority\" must be an integer"),
        (r#"{"spec":"yes"}"#, "\"spec\" must be a boolean"),
    ] {
        assert_json(
            &human_call(&server, "PATCH", "/api/issues/TAC-1", body),
            400,
            &validation(message),
        );
    }

    let edited = issue_json(
        1,
        "TAC-1",
        1,
        "Renamed",
        "New desc",
        "todo",
        false,
        &["backlog", "in_progress"],
        1,
        None,
        None,
        &[],
    );
    // Field edits are not status history: the response changes and the
    // timeline still holds only the seeded `created` event (`issues.ts:337-351`).
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/issues/TAC-1",
            r#"{"title":"Renamed","description":"New desc","priority":1}"#,
        ),
        200,
        &json!({"issue": edited}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": edited,
            "events": [event_json(1, 1, "created", "human", None, Some("todo"), None)],
            "children": []
        }),
    );

    // An unknown key fails the use case after its field validation.
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/NOPE-1", r#"{"title":"x"}"#),
        404,
        &not_found("issue \"NOPE-1\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn patch_spec_marking_and_unmarking_follow_the_transition_rules() {
    let db = fresh_db("http_issue_writes_spec").await;
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 2);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values (1, 1, 'TAC-1', 'Seed work', 'backlog', 3);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'backlog');",
    )
    .await
    .expect("seed a backlog issue with its created event");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // Marking a backlog issue as a spec records the spec event, then normalizes
    // backlog to todo as a regular legal edge (`issues.ts:291-317`).
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", r#"{"spec":true}"#),
        200,
        &json!({"issue": issue_json(
            1,
            "TAC-1",
            1,
            "Seed work",
            "",
            "todo",
            true,
            &["in_progress"],
            3,
            None,
            None,
            &[],
        )}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "Seed work", "", "todo", true, &["in_progress"], 3, None, None, &[],
            ),
            "events": [
                event_json(1, 1, "created", "human", None, Some("backlog"), None),
                event_json(2, 1, "spec", "human", None, None, Some("marked as spec")),
                event_json(3, 1, "status", "human", Some("backlog"), Some("todo"), None)
            ],
            "children": []
        }),
    );

    // Unmarking keeps the todo status, restores the regular edges, and records
    // the `unmarked` spec event without touching labels (`issues.ts:318-328`).
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", r#"{"spec":false}"#),
        200,
        &json!({"issue": issue_json(
            1,
            "TAC-1",
            1,
            "Seed work",
            "",
            "todo",
            false,
            &["backlog", "in_progress"],
            3,
            None,
            None,
            &[],
        )}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1,
                "TAC-1",
                1,
                "Seed work",
                "",
                "todo",
                false,
                &["backlog", "in_progress"],
                3,
                None,
                None,
                &[],
            ),
            "events": [
                event_json(1, 1, "created", "human", None, Some("backlog"), None),
                event_json(2, 1, "spec", "human", None, None, Some("marked as spec")),
                event_json(3, 1, "status", "human", Some("backlog"), Some("todo"), None),
                event_json(4, 1, "spec", "human", None, None, Some("unmarked"))
            ],
            "children": []
        }),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn labels_are_normalized_and_recorded_as_one_event() {
    let db = fresh_db("http_issue_writes_labels").await;
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 2);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values (1, 1, 'TAC-1', 'Seed work', 'todo', 3);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed the project, issue, and created event");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");

    // The action branch matches on POST, so it authenticates before the body;
    // the human check comes before parsing (`app.ts:690-700`).
    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues/TAC-1/labels",
            None,
            Some(r#"{"labels":[]}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "POST",
            "/api/issues/TAC-1/labels",
            r#"{"labels":["agent-label"]}"#,
        ),
        403,
        &forbidden("this action is restricted to humans"),
    );

    // `stringArrayField` rejects non-string members before the use case.
    for body in [
        r#"{"labels":"bug"}"#,
        r#"{"labels":[1]}"#,
        r#"{"labels":["bug",null]}"#,
    ] {
        assert_json(
            &human_call(&server, "POST", "/api/issues/TAC-1/labels", body),
            400,
            &validation("\"labels\" must be an array of strings"),
        );
    }

    // Names are trimmed, de-duplicated, and sorted (validation.rs:209-226).
    let labelled = issue_json(
        1,
        "TAC-1",
        1,
        "Seed work",
        "",
        "todo",
        false,
        &["backlog", "in_progress"],
        3,
        None,
        None,
        &["bug", "ui"],
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/labels",
            r#"{"labels":[" ui ","bug","ui","  bug  "]}"#,
        ),
        200,
        &json!({"issue": labelled}),
    );
    // The whole replacement is exactly one `labels` event carrying the
    // normalized set.
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": labelled,
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(
                    2,
                    1,
                    "labels",
                    "human",
                    None,
                    None,
                    Some("{\"labels\":[\"bug\",\"ui\"]}"),
                )
            ],
            "children": []
        }),
    );

    // An empty array clears the set and is still one event.
    let cleared = issue_json(
        1,
        "TAC-1",
        1,
        "Seed work",
        "",
        "todo",
        false,
        &["backlog", "in_progress"],
        3,
        None,
        None,
        &[],
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/labels",
            r#"{"labels":[]}"#,
        ),
        200,
        &json!({"issue": cleared}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": cleared,
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(
                    2,
                    1,
                    "labels",
                    "human",
                    None,
                    None,
                    Some("{\"labels\":[\"bug\",\"ui\"]}"),
                ),
                event_json(3, 1, "labels", "human", None, None, Some("{\"labels\":[]}"))
            ],
            "children": []
        }),
    );

    // The use case still resolves the issue after normalization.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/NOPE-1/labels",
            r#"{"labels":[]}"#,
        ),
        404,
        &not_found("issue \"NOPE-1\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn unblock_is_human_only_and_requires_an_active_block() {
    let db = fresh_db("http_issue_writes_unblock").await;
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 3);\n\
         insert into issues\n\
         (project_id, number, key, title, status, priority, blocked_reason)\n\
         values\n\
         (1, 1, 'TAC-1', 'Blocked work', 'todo', 3, 'waiting on upstream'),\n\
         (1, 2, 'TAC-2', 'Second block', 'todo', 3, 'waiting on review');\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed two blocked issues");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");

    // The action branch authenticates first, then refuses non-humans, exactly
    // like Node (`app.ts:737-748`).
    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues/TAC-1/unblock",
            None,
            Some("{}"),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "POST",
            "/api/issues/TAC-1/unblock",
            "{}",
        ),
        403,
        &forbidden("this action is restricted to humans"),
    );

    let unblocked = issue_json(
        1,
        "TAC-1",
        1,
        "Blocked work",
        "",
        "todo",
        false,
        &["backlog", "in_progress"],
        3,
        None,
        None,
        &[],
    );
    // The reason clears; status and claim are untouched, and one `unblocked`
    // event records the action (`blocking.ts:130-178`).
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/unblock", "{}"),
        200,
        &json!({"issue": unblocked}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": unblocked,
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(2, 1, "unblocked", "human", None, None, None)
            ],
            "children": []
        }),
    );

    // A second unblock is the use case's validation failure.
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/unblock", "{}"),
        400,
        &validation("issue \"TAC-1\" is not blocked"),
    );

    // An absent body reads as `{}` and still unblocks; Node never requires one
    // on this route (`app.ts:745`).
    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues/TAC-2/unblock",
            Some(&human),
            None,
        ),
        200,
        &json!({"issue": issue_json(
            2,
            "TAC-2",
            2,
            "Second block",
            "",
            "todo",
            false,
            &["backlog", "in_progress"],
            3,
            None,
            None,
            &[],
        )}),
    );

    // An unknown key fails after the human check.
    assert_json(
        &human_call(&server, "POST", "/api/issues/NOPE-1/unblock", "{}"),
        404,
        &not_found("issue \"NOPE-1\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn other_issue_shapes_keep_the_constant_route_404() {
    let db = fresh_db("http_issue_writes_404").await;
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // The two-segment issue detail resolves auth before the method switch
    // (`app.ts:628-655`): without a credential `POST` is a 401, and with one it
    // is the constant route 404 because `POST` is not a detail method.
    assert_json(
        &send(&server, "POST", "/api/issues/TAC-1", None, Some("{}")),
        401,
        &not_authenticated("authentication required"),
    );
    let response = send(
        &server,
        "POST",
        "/api/issues/TAC-1",
        Some(&human),
        Some("{}"),
    );
    assert!(
        response.header("allow").is_none(),
        "POST /api/issues/TAC-1 carried an Allow header"
    );
    assert_json(&response, 404, &route_not_found());

    // These shapes are outside the native write and agent-flow branches
    // (transition, comments, relations, block, and release are now native and
    // are covered by `http_agent_flow.rs`), and outside the read module's
    // two-segment GET. None of them commits to a branch that resolves an actor,
    // so each one is the dispatcher's constant route 404 rather than a 401 or a
    // 405 (`app.ts:596-760`). In particular, the third-segment action branches
    // authenticate only inside a matched method, so an unknown action is a 404
    // without a credential.
    for (method, path, body) in [
        ("PATCH", "/api/issues", Some("{}")),
        ("POST", "/api/issues/TAC-1/unknown", Some("{}")),
        ("GET", "/api/issues/TAC-1/labels", None),
        (
            "PATCH",
            "/api/issues/TAC-1/labels",
            Some(r#"{"labels":[]}"#),
        ),
    ] {
        let response = send(&server, method, path, None, body);
        assert!(
            response.header("allow").is_none(),
            "{method} {path} carried an Allow header"
        );
        assert_json(&response, 404, &route_not_found());
    }

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn deeper_action_segments_still_run_the_node_write() {
    let db = fresh_db("http_issue_writes_deeper_actions").await;
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 2);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values (1, 1, 'TAC-1', 'Seed work', 'todo', 3);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed the project, issue, and created event");
    let server = Server::start(&db);

    // Node keys the action branch on `segments[2]` alone (`app.ts:683`,
    // `735`), so a deeper path still runs the write on `segments[1]`.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/labels/deeper",
            r#"{"labels":["deep"]}"#,
        ),
        200,
        &json!({"issue": issue_json(
            1,
            "TAC-1",
            1,
            "Seed work",
            "",
            "todo",
            false,
            &["backlog", "in_progress"],
            3,
            None,
            None,
            &["deep"],
        )}),
    );
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/unblock/deeper", "{}"),
        400,
        &validation("issue \"TAC-1\" is not blocked"),
    );
    // Only the labels and unblock actions are this module's; another action
    // at the same depth keeps the constant route 404.
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/commentary", "{}"),
        404,
        &route_not_found(),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_links_a_feature_and_rejects_bad_references() {
    let db = fresh_db("http_issue_writes_create_feature").await;
    db.execute(
        "insert into projects (key, name) values ('TAC', 'Tactics');\n\
         insert into project_features (project_id, number, title, status)\n\
         values (1, 1, 'Ship it', 'planned');",
    )
    .await
    .expect("seed the project and feature");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // The body helper rejects any present non-integer (`body.rs`,
    // `optionalNumberField`).
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"First issue","feature":"one"}"#,
        ),
        400,
        &validation("\"feature\" must be an integer"),
    );

    // The use case resolves the number inside the project before the insert.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"First issue","feature":9}"#,
        ),
        404,
        &not_found("feature F9 not found in project \"TAC\""),
    );

    // A valid number attaches the `{number, title, status}` link to the
    // created issue.
    let created = with_feature(
        issue_json(
            1,
            "TAC-1",
            1,
            "First issue",
            "",
            "backlog",
            false,
            &["todo"],
            3,
            None,
            None,
            &[],
        ),
        1,
        "Ship it",
        "planned",
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues",
            r#"{"project":"TAC","title":"First issue","feature":1}"#,
        ),
        201,
        &json!({"issue": created}),
    );

    // Creation records only the `created` event; the relation rides on the
    // issue payload.
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": created,
            "events": [event_json(1, 1, "created", "human", None, Some("backlog"), None)],
            "children": []
        }),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn patch_sets_switches_and_clears_the_feature_link() {
    let db = fresh_db("http_issue_writes_patch_feature").await;
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 2);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values (1, 1, 'TAC-1', 'Seed work', 'todo', 3);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo');\n\
         insert into project_features (project_id, number, title, status)\n\
         values (1, 1, 'Ship it', 'planned'), (1, 2, 'Polish', 'in_progress');",
    )
    .await
    .expect("seed the project, issue, created event, and features");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // The nullable body helper rejects a present non-integer but accepts
    // null, which the use case reads as a clear.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/issues/TAC-1",
            r#"{"feature":"one"}"#,
        ),
        400,
        &validation("\"feature\" must be an integer"),
    );
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", r#"{"feature":9}"#),
        404,
        &not_found("feature F9 not found in project \"TAC\""),
    );

    let base = |feature: Option<(i32, &str, &str)>| {
        let issue = issue_json(
            1,
            "TAC-1",
            1,
            "Seed work",
            "",
            "todo",
            false,
            &["backlog", "in_progress"],
            3,
            None,
            None,
            &[],
        );
        match feature {
            Some((number, title, status)) => with_feature(issue, number, title, status),
            None => issue,
        }
    };

    // Setting records one `feature` event whose body names the feature.
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", r#"{"feature":1}"#),
        200,
        &json!({"issue": base(Some((1, "Ship it", "planned")))}),
    );
    // Repeating the same number is a no-op: no second event is appended.
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", r#"{"feature":1}"#),
        200,
        &json!({"issue": base(Some((1, "Ship it", "planned")))}),
    );
    // Switching to another feature records a new link event.
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", r#"{"feature":2}"#),
        200,
        &json!({"issue": base(Some((2, "Polish", "in_progress")))}),
    );
    // `null` clears the link and records `unlinked`.
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-1", r#"{"feature":null}"#),
        200,
        &json!({"issue": base(None)}),
    );

    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": base(None),
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(2, 1, "feature", "human", None, None, Some("linked to F1")),
                event_json(3, 1, "feature", "human", None, None, Some("linked to F2")),
                event_json(4, 1, "feature", "human", None, None, Some("unlinked"))
            ],
            "children": []
        }),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn patch_sets_switches_and_clears_the_parent() {
    let db = fresh_db("http_issue_writes_patch_parent").await;
    db.execute(
        "insert into projects (key, name, next_number) values\n\
         ('TAC', 'Tactics', 6), ('OPS', 'Operations', 2);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values (1, 1, 'TAC-1', 'Parent A', 'todo', 3),\n\
                (1, 2, 'TAC-2', 'Parent B', 'todo', 3),\n\
                (1, 3, 'TAC-3', 'Mover', 'todo', 3),\n\
                (2, 1, 'OPS-1', 'Other project', 'todo', 3);\n\
         insert into issues (project_id, number, key, title, status, priority, is_spec)\n\
         values (1, 4, 'TAC-4', 'Sealed spec', 'done', 3, true);\n\
         insert into issues (project_id, number, key, title, status, priority, parent_id)\n\
         values (1, 5, 'TAC-5', 'Descendant', 'todo', 3, 3);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (3, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed parent hierarchy");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");

    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "PATCH",
            "/api/issues/TAC-3",
            r#"{"parent":"TAC-1"}"#,
        ),
        403,
        &forbidden("this action is restricted to humans"),
    );

    for (body, message) in [
        (r#"{"parent":1}"#, "\"parent\" must be a string"),
        (
            r#"{"parent":"TAC-3"}"#,
            "issue \"TAC-3\" cannot be its own parent",
        ),
        (
            r#"{"parent":"TAC-5"}"#,
            "parent issue \"TAC-5\" is a descendant of issue \"TAC-3\"",
        ),
        (
            r#"{"parent":"OPS-1"}"#,
            "parent issue \"OPS-1\" is in project \"OPS\", not \"TAC\"",
        ),
        (
            r#"{"parent":"TAC-4"}"#,
            "cannot add a child to spec \"TAC-4\" while it is done",
        ),
    ] {
        assert_json(
            &human_call(&server, "PATCH", "/api/issues/TAC-3", body),
            400,
            &validation(message),
        );
    }
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/issues/TAC-3",
            r#"{"parent":"TAC-99"}"#,
        ),
        404,
        &not_found("parent issue \"TAC-99\" not found"),
    );

    let mover = |title: &str, parent: Option<(i32, &str)>| {
        issue_json(
            3,
            "TAC-3",
            3,
            title,
            "",
            "todo",
            false,
            &["backlog", "in_progress"],
            3,
            parent,
            None,
            &[],
        )
    };
    assert_json(
        &server.call("GET", "/api/issues/TAC-3", Some(&human), None),
        200,
        &json!({
            "issue": mover("Mover", None),
            "events": [event_json(1, 3, "created", "human", None, Some("todo"), None)],
            "children": [{"key": "TAC-5", "title": "Descendant", "status": "todo"}]
        }),
    );

    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/issues/TAC-3",
            r#"{"parent":"TAC-1"}"#,
        ),
        200,
        &json!({"issue": mover("Mover", Some((1, "TAC-1")))}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "Parent A", "", "todo", false, &["backlog", "in_progress"],
                3, None, None, &[],
            ),
            "events": [],
            "children": [{"key": "TAC-3", "title": "Mover", "status": "todo"}]
        }),
    );

    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/issues/TAC-3",
            r#"{"parent":"TAC-0002"}"#,
        ),
        200,
        &json!({"issue": mover("Mover", Some((2, "TAC-2")))}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "Parent A", "", "todo", false, &["backlog", "in_progress"],
                3, None, None, &[],
            ),
            "events": [],
            "children": []
        }),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-2", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                2, "TAC-2", 2, "Parent B", "", "todo", false, &["backlog", "in_progress"],
                3, None, None, &[],
            ),
            "events": [],
            "children": [{"key": "TAC-3", "title": "Mover", "status": "todo"}]
        }),
    );

    // Omitting `parent` leaves the current parent alone.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/issues/TAC-3",
            r#"{"title":"Moved"}"#,
        ),
        200,
        &json!({"issue": mover("Moved", Some((2, "TAC-2")))}),
    );

    // `null` clears the parent; no parent change appends an event.
    assert_json(
        &human_call(&server, "PATCH", "/api/issues/TAC-3", r#"{"parent":null}"#),
        200,
        &json!({"issue": mover("Moved", None)}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-2", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                2, "TAC-2", 2, "Parent B", "", "todo", false, &["backlog", "in_progress"],
                3, None, None, &[],
            ),
            "events": [],
            "children": []
        }),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-3", Some(&human), None),
        200,
        &json!({
            "issue": mover("Moved", None),
            "events": [event_json(1, 3, "created", "human", None, Some("todo"), None)],
            "children": [{"key": "TAC-5", "title": "Descendant", "status": "todo"}]
        }),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}
