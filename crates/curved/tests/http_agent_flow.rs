//! Binary-level contract for the B5 agent flow: issue transition, comments,
//! relations add/remove, block, release, and `POST /api/claims/next`.
//!
//! Every case drives the real `curved serve` child over a raw loopback socket
//! against a freshly migrated throwaway database, exactly like
//! `http_issue_writes.rs`. The assertions pin the bytes a browser sees: status,
//! the `{issue}`/`{event}` envelopes, the actor-relative `allowedTransitions`,
//! sorted relation sets, timeline events, and Node's exact auth ordering and
//! error messages.
//!
//! The claim cases cover the HTTP edge only: success, `agent_busy`,
//! `no_ready_issue`, project validation, the route-404-before-auth shape, and
//! the per-agent/per-project fence with a second agent and a second project.
//! The 50-round concurrent race runs twice: here through the HTTP lane and in
//! `cli_agent_claim.rs` through CLI processes.
//!
//! Timestamps are normalized to `<timestamp>` by [`http_support::assert_json`].

mod http_support;

use std::sync::Barrier;
use std::thread;

use curved_testing::TestDb;
use http_support::*;
use serde_json::{Value, json};

/// One issue as the routes serialize it under `{"issue": ...}`. Every test
/// here uses a regular, top-level issue in `TAC` (project id 1) or `DEL`
/// (project id 2), so the spec, description, parent, and label fields stay
/// fixed; `allowedTransitions` is passed because it is actor-relative.
#[allow(clippy::too_many_arguments)]
fn issue_json(
    id: i32,
    key: &str,
    project_id: i32,
    project_key: &str,
    number: i32,
    title: &str,
    status: &str,
    allowed: &[&str],
    priority: i64,
    claimed_by: Option<&str>,
    blocks: &[&str],
    blocked_by: &[&str],
    blocked_reason: Option<&str>,
) -> Value {
    json!({
        "id": id,
        "key": key,
        "projectId": project_id,
        "projectKey": project_key,
        "number": number,
        "title": title,
        "description": "",
        "status": status,
        "isSpec": false,
        "allowedTransitions": allowed,
        "priority": priority,
        "parentId": null,
        "parentKey": null,
        "blockedReason": blocked_reason,
        "claimedBy": claimed_by,
        "labels": [],
        "relations": {"blocks": blocks, "blockedBy": blocked_by},
        "createdAt": "<timestamp>",
        "updatedAt": "<timestamp>"
    })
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

fn illegal(message: &str) -> Value {
    json!({"error": {"code": "illegal_transition", "message": message}})
}

fn agent_busy(message: &str) -> Value {
    json!({"error": {"code": "agent_busy", "message": message}})
}

fn no_ready_issue(message: &str) -> Value {
    json!({"error": {"code": "no_ready_issue", "message": message}})
}

fn internal() -> Value {
    json!({"error": {"code": "internal", "message": "Internal server error"}})
}

#[tokio::test]
async fn transition_contract_records_events_and_claim_side_effects() {
    let db = fresh_db("http_agent_flow_transition").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    let _bob = db.seed_agent("bob").await.expect("seed bob");
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 4);\n\
         insert into issues (project_id, number, key, title, status, priority, claimed_by)\n\
         values\n\
         (1, 1, 'TAC-1', 'First', 'todo', 3, null),\n\
         (1, 2, 'TAC-2', 'Second', 'todo', 3, 'bob'),\n\
         (1, 3, 'TAC-3', 'Third', 'todo', 3, null);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values\n\
         (1, 'created', 'human', null, 'todo'),\n\
         (2, 'created', 'human', null, 'todo'),\n\
         (3, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed transition fixtures");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // Node resolves auth before the body on every action branch, so a missing
    // credential is a 401 even when the body is malformed.
    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues/TAC-1/transition",
            None,
            Some("{"),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    // `stringField(body, "to")` runs before the use case.
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/transition", "{}"),
        400,
        &validation("\"to\" must be a string"),
    );
    // The graph rejects todo -> done before any actor check.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/transition",
            r#"{"to":"done"}"#,
        ),
        409,
        &illegal("issue \"TAC-1\" cannot move from \"todo\" to \"done\""),
    );
    // A legal edge is not enough: an agent may not move an issue another
    // agent holds.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-2/transition",
            r#"{"to":"in_progress"}"#,
        ),
        403,
        &forbidden("agent \"alice\" may not move issue \"TAC-2\" from \"todo\" to \"in_progress\""),
    );
    // A non-JSON body is rejected before the write.
    assert_json(
        &server.request(
            "POST",
            "/api/issues/TAC-1/transition",
            &[
                ("Authorization", human.as_str()),
                ("Content-Type", "text/plain"),
            ],
            Some(br#"{"to":"in_progress"}"#),
        ),
        400,
        &validation("request body must be sent with Content-Type application/json"),
    );

    // A human moves TAC-1 to in_progress; the body is trimmed and the response
    // is re-projected through the human's matrix.
    let tac1_in_progress = issue_json(
        1,
        "TAC-1",
        1,
        "TAC",
        1,
        "First",
        "in_progress",
        &["todo", "in_review"],
        3,
        None,
        &[],
        &[],
        None,
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/transition",
            r#"{"to":"in_progress","body":"  starting  "}"#,
        ),
        200,
        &json!({"issue": tac1_in_progress}),
    );

    // An agent claims TAC-3 through the same route: the todo -> in_progress
    // edge sets the claim as a side effect and exposes the owning agent's
    // in_progress edges.
    let tac3_in_progress = issue_json(
        3,
        "TAC-3",
        1,
        "TAC",
        3,
        "Third",
        "in_progress",
        &["todo", "in_review"],
        3,
        Some("alice"),
        &[],
        &[],
        None,
    );
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-3/transition",
            r#"{"to":"in_progress"}"#,
        ),
        200,
        &json!({"issue": tac3_in_progress}),
    );

    // The status event records the trimmed body for the human move and a null
    // body for the agent move; the human still sees the human matrix on a read.
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "TAC", 1, "First", "in_progress", &["todo", "in_review"],
                3, None, &[], &[], None,
            ),
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(4, 1, "status", "human", Some("todo"), Some("in_progress"), Some("starting"))
            ],
            "children": []
        }),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-3", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                3, "TAC-3", 1, "TAC", 3, "Third", "in_progress", &["todo", "in_review"],
                3, Some("alice"), &[], &[], None,
            ),
            "events": [
                event_json(3, 3, "created", "human", None, Some("todo"), None),
                event_json(5, 3, "status", "agent", Some("todo"), Some("in_progress"), None)
            ],
            "children": []
        }),
    );

    // Node keys the action on `segments[2]` and ignores deeper segments.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/transition/deeper",
            r#"{"to":"todo"}"#,
        ),
        200,
        &json!({"issue": issue_json(
            1, "TAC-1", 1, "TAC", 1, "First", "todo", &["backlog", "in_progress"],
            3, None, &[], &[], None,
        )}),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn comments_trim_validate_ownership_and_record_events() {
    let db = fresh_db("http_agent_flow_comments").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    let bob = db.seed_agent("bob").await.expect("seed bob");
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 3);\n\
         insert into issues (project_id, number, key, title, status, priority, claimed_by)\n\
         values\n\
         (1, 1, 'TAC-1', 'First', 'todo', 3, null),\n\
         (1, 2, 'TAC-2', 'Second', 'in_progress', 3, 'alice');\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo'),\n\
                (2, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed comment fixtures");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues/TAC-1/comments",
            None,
            Some(r#"{"body":"hi"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/comments", "{}"),
        400,
        &validation("\"body\" must be a string"),
    );
    // validateCommentBody trims before the empty check.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/comments",
            r#"{"body":"   \n\t "}"#,
        ),
        400,
        &validation("comment body must not be empty"),
    );

    // A human comment is 201 with the stored (trimmed) event.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/comments",
            r#"{"body":"  first note  "}"#,
        ),
        201,
        &json!({"event": event_json(3, 1, "comment", "human", None, None, Some("first note"))}),
    );

    // An agent may not comment on another agent's claimed issue.
    assert_json(
        &agent_call(
            &server,
            &bob,
            "POST",
            "/api/issues/TAC-2/comments",
            r#"{"body":"nope"}"#,
        ),
        403,
        &forbidden("agent \"bob\" may not comment on issue \"TAC-2\" claimed by \"alice\""),
    );
    // The claim holder may.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-2/comments",
            r#"{"body":"working"}"#,
        ),
        201,
        &json!({"event": event_json(4, 2, "comment", "agent", None, None, Some("working"))}),
    );

    // Node ignores a deeper segment after the action.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/comments/deeper",
            r#"{"body":"deeper"}"#,
        ),
        201,
        &json!({"event": event_json(5, 1, "comment", "human", None, None, Some("deeper"))}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "TAC", 1, "First", "todo", &["backlog", "in_progress"],
                3, None, &[], &[], None,
            ),
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(3, 1, "comment", "human", None, None, Some("first note")),
                event_json(5, 1, "comment", "human", None, None, Some("deeper"))
            ],
            "children": []
        }),
    );

    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/NOPE-1/comments",
            r#"{"body":"x"}"#,
        ),
        404,
        &not_found("issue \"NOPE-1\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn relations_add_remove_are_sorted_and_idempotent() {
    let db = fresh_db("http_agent_flow_relations").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 5);\n\
         insert into issues (project_id, number, key, title, status, priority)\n\
         values\n\
         (1, 1, 'TAC-1', 'One', 'todo', 3),\n\
         (1, 2, 'TAC-2', 'Two', 'todo', 3),\n\
         (1, 3, 'TAC-3', 'Three', 'todo', 3),\n\
         (1, 4, 'TAC-4', 'Four', 'todo', 3);\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo'),\n\
                (2, 'created', 'human', null, 'todo'),\n\
                (3, 'created', 'human', null, 'todo'),\n\
                (4, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed relation fixtures");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    fn tac1(blocks: &[&str], blocked_by: &[&str]) -> Value {
        issue_json(
            1,
            "TAC-1",
            1,
            "TAC",
            1,
            "One",
            "todo",
            &["backlog", "in_progress"],
            3,
            None,
            blocks,
            blocked_by,
            None,
        )
    }

    // Add two blockers in an order that is not the canonical order; the
    // response hydrates sorted sets.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/relations",
            r#"{"blocking":"TAC-3"}"#,
        ),
        200,
        &json!({"issue": tac1(&[], &["TAC-3"])}),
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/relations",
            r#"{"blocking":"TAC-2"}"#,
        ),
        200,
        &json!({"issue": tac1(&[], &["TAC-2", "TAC-3"])}),
    );
    // The relation is directional: `:key` is blocked, `blocking` blocks it.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-4/relations",
            r#"{"blocking":"TAC-1"}"#,
        ),
        200,
        &json!({"issue": issue_json(
            4, "TAC-4", 1, "TAC", 4, "Four", "todo", &["backlog", "in_progress"],
            3, None, &[], &["TAC-1"], None,
        )}),
    );
    // Repeating an add is a no-op: same body, no second event.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/relations",
            r#"{"blocking":"TAC-3"}"#,
        ),
        200,
        &json!({"issue": tac1(&["TAC-4"], &["TAC-2", "TAC-3"])}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": tac1(&["TAC-4"], &["TAC-2", "TAC-3"]),
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(5, 1, "relation", "human", None, None,
                    Some(r#"{"blocking":"TAC-3","blocked":"TAC-1"}"#)),
                event_json(6, 1, "relation", "human", None, None,
                    Some(r#"{"blocking":"TAC-2","blocked":"TAC-1"}"#))
            ],
            "children": []
        }),
    );

    // Remove one edge; the removed event records the direction and the flag.
    assert_json(
        &human_call(&server, "DELETE", "/api/issues/TAC-1/relations/TAC-3", ""),
        200,
        &json!({"issue": tac1(&["TAC-4"], &["TAC-2"])}),
    );
    // A second remove is a no-op.
    assert_json(
        &human_call(&server, "DELETE", "/api/issues/TAC-1/relations/TAC-3", ""),
        200,
        &json!({"issue": tac1(&["TAC-4"], &["TAC-2"])}),
    );
    // `decodeURIComponent` runs on the blocked segment only, so an encoded
    // hyphen names TAC-2.
    assert_json(
        &send(
            &server,
            "DELETE",
            "/api/issues/TAC-1/relations/TAC%2D2",
            Some(&human),
            None,
        ),
        200,
        &json!({"issue": tac1(&["TAC-4"], &[])}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": tac1(&["TAC-4"], &[]),
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(5, 1, "relation", "human", None, None,
                    Some(r#"{"blocking":"TAC-3","blocked":"TAC-1"}"#)),
                event_json(6, 1, "relation", "human", None, None,
                    Some(r#"{"blocking":"TAC-2","blocked":"TAC-1"}"#)),
                event_json(8, 1, "relation", "human", None, None,
                    Some(r#"{"blocking":"TAC-3","blocked":"TAC-1","removed":true}"#)),
                event_json(9, 1, "relation", "human", None, None,
                    Some(r#"{"blocking":"TAC-2","blocked":"TAC-1","removed":true}"#))
            ],
            "children": []
        }),
    );

    // Relations are planning metadata: a self edge and a missing blocker are
    // validation, and an unknown blocked issue is not_found.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/relations",
            r#"{"blocking":"TAC-1"}"#,
        ),
        400,
        &validation("issue \"TAC-1\" cannot block itself"),
    );
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/relations", "{}"),
        400,
        &validation("\"blocking\" must be a string"),
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/NOPE-1/relations",
            r#"{"blocking":"TAC-2"}"#,
        ),
        404,
        &not_found("issue \"NOPE-1\" not found"),
    );

    // A malformed escape makes Node throw a URIError, which the HTTP adapter
    // renders as the fixed internal 500.
    assert_json(
        &send(
            &server,
            "DELETE",
            "/api/issues/TAC-1/relations/%ZZ",
            Some(&human),
            None,
        ),
        500,
        &internal(),
    );
    // Node requires exactly one blocked segment, so a deeper DELETE falls
    // through to the constant route 404.
    assert_json(
        &human_call(
            &server,
            "DELETE",
            "/api/issues/TAC-1/relations/TAC-4/extra",
            "",
        ),
        404,
        &route_not_found(),
    );

    // Agent relation events carry the agent name in the body, and the response
    // is projected through the agent's matrix.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-2/relations",
            r#"{"blocking":"TAC-3"}"#,
        ),
        200,
        &json!({"issue": issue_json(
            2, "TAC-2", 1, "TAC", 2, "Two", "todo", &["in_progress"],
            3, None, &[], &["TAC-3"], None,
        )}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-2", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                2, "TAC-2", 1, "TAC", 2, "Two", "todo", &["backlog", "in_progress"],
                3, None, &[], &["TAC-3"], None,
            ),
            "events": [
                event_json(2, 2, "created", "human", None, Some("todo"), None),
                event_json(10, 2, "relation", "agent", None, None,
                    Some(r#"{"blocking":"TAC-3","blocked":"TAC-2","agent":"alice"}"#))
            ],
            "children": []
        }),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn block_releases_the_claim_and_records_the_reason() {
    let db = fresh_db("http_agent_flow_block").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 2);\n\
         insert into issues (project_id, number, key, title, status, priority, claimed_by)\n\
         values (1, 1, 'TAC-1', 'Blocked work', 'in_progress', 3, 'alice');\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed block fixtures");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // Auth first, agent gate second, body third: a missing credential is 401
    // and a human with a malformed body is the 403 gate, not a parse error.
    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues/TAC-1/block",
            None,
            Some(r#"{"reason":"x"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/block", "{"),
        403,
        &forbidden("this action is restricted to agents"),
    );

    // The block trims the reason, clears the claim, and returns the issue to
    // todo; the agent reader sees the todo -> in_progress edge again.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-1/block",
            r#"{"reason":"  waiting on upstream \n"}"#,
        ),
        200,
        &json!({"issue": issue_json(
            1, "TAC-1", 1, "TAC", 1, "Blocked work", "todo", &["in_progress"],
            3, None, &[], &[], Some("waiting on upstream"),
        )}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "TAC", 1, "Blocked work", "todo",
                &["backlog", "in_progress"], 3, None, &[], &[], Some("waiting on upstream"),
            ),
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(2, 1, "blocked", "agent", Some("in_progress"), Some("todo"),
                    Some("waiting on upstream"))
            ],
            "children": []
        }),
    );
    assert_eq!(
        db.issue_state("TAC-1").await.expect("read issue state"),
        ("todo".to_owned(), None),
        "block must clear the claim"
    );

    // The ownership check runs before the status check, and a missing reason
    // is the route's field helper.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-1/block",
            r#"{"reason":"again"}"#,
        ),
        403,
        &forbidden("agent \"alice\" may not block issue \"TAC-1\" claimed by \"null\""),
    );
    assert_json(
        &agent_call(&server, &alice, "POST", "/api/issues/TAC-1/block", "{}"),
        400,
        &validation("\"reason\" must be a string"),
    );
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/NOPE-1/block",
            r#"{"reason":"x"}"#,
        ),
        404,
        &not_found("issue \"NOPE-1\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn release_requires_an_owned_in_progress_issue() {
    let db = fresh_db("http_agent_flow_release").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    let bob = db.seed_agent("bob").await.expect("seed bob");
    db.execute(
        "insert into projects (key, name, next_number) values ('TAC', 'Tactics', 2);\n\
         insert into issues (project_id, number, key, title, status, priority, claimed_by)\n\
         values (1, 1, 'TAC-1', 'Claimed work', 'in_progress', 3, 'alice');\n\
         insert into issue_events (issue_id, kind, actor_type, from_status, to_status)\n\
         values (1, 'created', 'human', null, 'todo');",
    )
    .await
    .expect("seed release fixtures");
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    assert_json(
        &send(&server, "POST", "/api/issues/TAC-1/release", None, None),
        401,
        &not_authenticated("authentication required"),
    );
    // The agent gate precedes the read-and-discard body.
    assert_json(
        &human_call(&server, "POST", "/api/issues/TAC-1/release", "{"),
        403,
        &forbidden("this action is restricted to agents"),
    );
    // An agent does read the body, so malformed JSON is a validation error.
    assert_json(
        &agent_call(&server, &alice, "POST", "/api/issues/TAC-1/release", "{"),
        400,
        &validation("request body must be valid JSON"),
    );

    // Releasing the claim returns the issue to todo and clears `claimedBy`.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-1/release",
            r#"{"ignored":true}"#,
        ),
        200,
        &json!({"issue": issue_json(
            1, "TAC-1", 1, "TAC", 1, "Claimed work", "todo", &["in_progress"],
            3, None, &[], &[], None,
        )}),
    );
    assert_json(
        &server.call("GET", "/api/issues/TAC-1", Some(&human), None),
        200,
        &json!({
            "issue": issue_json(
                1, "TAC-1", 1, "TAC", 1, "Claimed work", "todo",
                &["backlog", "in_progress"], 3, None, &[], &[], None,
            ),
            "events": [
                event_json(1, 1, "created", "human", None, Some("todo"), None),
                event_json(2, 1, "release", "agent", Some("in_progress"), Some("todo"), None)
            ],
            "children": []
        }),
    );

    // Ownership is checked before the status; a non-owner fails first.
    assert_json(
        &agent_call(&server, &bob, "POST", "/api/issues/TAC-1/release", "{}"),
        403,
        &forbidden("agent \"bob\" may not release issue \"TAC-1\" claimed by \"null\""),
    );
    // An issue in review cannot be released.
    db.execute("update issues set status = 'in_review', claimed_by = 'alice' where key = 'TAC-1';")
        .await
        .expect("move the issue to review");
    assert_json(
        &agent_call(&server, &alice, "POST", "/api/issues/TAC-1/release", "{}"),
        409,
        &illegal("issue \"TAC-1\" cannot be released from \"in_review\""),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn claims_next_pins_queue_errors_and_the_project_fence() {
    let db = fresh_db("http_agent_flow_claims").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    let bob = db.seed_agent("bob").await.expect("seed bob");
    db.seed_project("TAC", "Tactics").await.expect("seed TAC");
    db.seed_project("DEL", "Delivery").await.expect("seed DEL");
    db.seed_issue("TAC", 1, "Ready one")
        .await
        .expect("seed TAC-1");
    db.seed_issue("TAC", 2, "Second ready")
        .await
        .expect("seed TAC-2");
    db.seed_issue("DEL", 1, "Other task")
        .await
        .expect("seed DEL-1");
    let server = Server::start(&db);

    // The claims branch checks its shape before auth: every mismatch is the
    // constant 404 without a credential, never a 401 or 405.
    for (method, path) in [
        ("POST", "/api/claims"),
        ("POST", "/api/claims/other"),
        ("POST", "/api/claims/next/extra"),
        ("GET", "/api/claims/next"),
        ("POST", "/api/claims/next/"),
    ] {
        let response = send(&server, method, path, None, Some("{}"));
        assert!(
            response.header("allow").is_none(),
            "{method} {path} carried an Allow header"
        );
        assert_json(&response, 404, &route_not_found());
    }

    assert_json(
        &send(&server, "POST", "/api/claims/next", None, Some("{}")),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &human_call(&server, "POST", "/api/claims/next", "{}"),
        403,
        &forbidden("this action is restricted to agents"),
    );

    // Alice claims TAC-1: a 201 issue in_progress owned by her.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/claims/next?project=TAC",
            "{}",
        ),
        201,
        &json!({"issue": issue_json(
            1, "TAC-1", 1, "TAC", 1, "Ready one", "in_progress",
            &["todo", "in_review"], 3, Some("alice"), &[], &[], None,
        )}),
    );
    // The fence is per agent and project: a second agent may take the other
    // ready issue in the same project.
    assert_json(
        &agent_call(&server, &bob, "POST", "/api/claims/next?project=TAC", "{}"),
        201,
        &json!({"issue": issue_json(
            2, "TAC-2", 1, "TAC", 2, "Second ready", "in_progress",
            &["todo", "in_review"], 3, Some("bob"), &[], &[], None,
        )}),
    );
    // Repeat claims in the same project name the held issue.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/claims/next?project=TAC",
            "{}",
        ),
        409,
        &agent_busy("agent \"alice\" already holds issue \"TAC-1\""),
    );
    assert_json(
        &agent_call(&server, &bob, "POST", "/api/claims/next?project=TAC", "{}"),
        409,
        &agent_busy("agent \"bob\" already holds issue \"TAC-2\""),
    );

    // The same agent may still claim in another project.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/claims/next?project=DEL",
            "{}",
        ),
        201,
        &json!({"issue": issue_json(
            3, "DEL-1", 2, "DEL", 1, "Other task", "in_progress",
            &["todo", "in_review"], 3, Some("alice"), &[], &[], None,
        )}),
    );

    // Body parsing happens before the queue: malformed JSON is a 400 even
    // though every issue is now claimed.
    assert_json(
        &agent_call(&server, &alice, "POST", "/api/claims/next", "{"),
        400,
        &validation("request body must be valid JSON"),
    );

    // With every ready issue claimed, an unscoped claim is `no_ready_issue`.
    assert_json(
        &agent_call(&server, &alice, "POST", "/api/claims/next", "{}"),
        409,
        &no_ready_issue("no ready issue is available for agent \"alice\""),
    );

    // The project filter validates before the busy check.
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/claims/next?project=nope",
            "{}",
        ),
        400,
        &validation("project key \"nope\" must match ^[A-Z][A-Z0-9]{1,9}$"),
    );
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/claims/next?project=NOPE",
            "{}",
        ),
        404,
        &not_found("project \"NOPE\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

/// One round of the HTTP claim race: a fresh contested project, a fresh second
/// project, and `agents.len()` simultaneous `POST /api/claims/next` calls at
/// the contested one.
///
/// The claims leave from their own threads against [`agent_request_at`],
/// because [`Server`] is not `Sync`; the barrier releases them together so the
/// requests race the same way four `curved claim` processes would.
async fn claim_race_round(db: &TestDb, port: u16, agents: &[(String, String)], round: usize) {
    let contested = format!("R{round:02}");
    let other = format!("S{round:02}");
    db.seed_project(&contested, &contested)
        .await
        .expect("insert contested project");
    let contested_id = db
        .seed_issue(&contested, 1, "Contested")
        .await
        .expect("insert contested issue");
    db.seed_project(&other, &other)
        .await
        .expect("insert second project");
    db.seed_issue(&other, 1, "Second project")
        .await
        .expect("insert second issue");

    let path = format!("/api/claims/next?project={contested}");
    let barrier = Barrier::new(agents.len());
    let responses = thread::scope(|scope| {
        let handles = agents
            .iter()
            .enumerate()
            .map(|(index, (_, token))| {
                let barrier = &barrier;
                let path = &path;
                scope.spawn(move || {
                    barrier.wait();
                    (index, agent_request_at(port, token, "POST", path, "{}"))
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("claim thread"))
            .collect::<Vec<_>>()
    });

    // Exactly one agent wins the queue; the other three find it empty. They
    // never hold the contested project, so their loss is `no_ready_issue`,
    // never `agent_busy`.
    let mut winner = None;
    for (index, response) in &responses {
        let name = &agents[*index].0;
        let body: Value = serde_json::from_str(&response.body)
            .unwrap_or_else(|error| panic!("round {round}: {name} body is JSON: {error}"));
        match response.status {
            201 => {
                assert!(winner.is_none(), "round {round}: more than one 201: {body}");
                assert_eq!(
                    body["issue"]["key"],
                    format!("{contested}-1"),
                    "round {round}: winner claimed key"
                );
                assert_eq!(
                    body["issue"]["claimedBy"],
                    name.as_str(),
                    "round {round}: winner claimant"
                );
                winner = Some(*index);
            }
            409 => {
                assert_eq!(
                    body["error"]["code"], "no_ready_issue",
                    "round {round}: loser {name} code: {body}"
                );
                assert_eq!(
                    body["error"]["message"],
                    format!("no ready issue is available for agent \"{name}\""),
                    "round {round}: loser {name} message"
                );
            }
            status => panic!("round {round}: agent {name} got {status}: {body}"),
        }
    }
    let winner = winner.unwrap_or_else(|| panic!("round {round}: expected exactly one winner"));
    let (winner_name, winner_token) = &agents[winner];

    // Exactly one `claim` event exists for the contested issue, and the row
    // points at the winner.
    let claims = db
        .claim_event_count(contested_id)
        .await
        .expect("count claim events");
    assert_eq!(claims, 1, "round {round}: claim event count");

    let (status, claimed_by) = db
        .issue_state_by_id(contested_id)
        .await
        .expect("read contested issue");
    assert_eq!(status, "in_progress", "round {round}: contested status");
    assert_eq!(
        claimed_by.as_deref(),
        Some(winner_name.as_str()),
        "round {round}: contested claimant"
    );

    // The fence is per agent and project: the winner cannot claim a second
    // issue in the project it already holds, and the error names that issue.
    let busy = agent_request_at(port, winner_token, "POST", &path, "{}");
    let busy_body: Value = serde_json::from_str(&busy.body).expect("busy body is JSON");
    assert_eq!(busy.status, 409, "round {round}: repeat claim status");
    assert_eq!(
        busy_body["error"]["code"], "agent_busy",
        "round {round}: repeat claim code: {busy_body}"
    );
    assert_eq!(
        busy_body["error"]["message"],
        format!("agent \"{winner_name}\" already holds issue \"{contested}-1\""),
        "round {round}: repeat claim message"
    );

    // A different project is still open to the same agent.
    let claimed = agent_request_at(
        port,
        winner_token,
        "POST",
        &format!("/api/claims/next?project={other}"),
        "{}",
    );
    let claimed_body: Value = serde_json::from_str(&claimed.body).expect("claim body is JSON");
    assert_eq!(
        claimed.status, 201,
        "round {round}: winner claims another project: {claimed_body}"
    );
    assert_eq!(
        claimed_body["issue"]["key"],
        format!("{other}-1"),
        "round {round}: second-project claim key"
    );
}

#[tokio::test]
async fn claim_race_50_rounds() {
    const AGENTS: usize = 4;
    const ROUNDS: usize = 50;

    let db = fresh_db("http_agent_flow_claim_race").await;

    let mut agents = Vec::with_capacity(AGENTS);
    for index in 0..AGENTS {
        let name = format!("racer{index}");
        let token = db.seed_agent(&name).await.expect("seed race agent");
        agents.push((name, token));
    }

    let server = Server::start(&db);
    let port = server.port();
    for round in 0..ROUNDS {
        claim_race_round(&db, port, &agents, round).await;
    }

    drop(server);
    db.drop().await.expect("drop test database");
}
