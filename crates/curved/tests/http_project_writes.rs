//! Binary-level contract for the `POST`, `PATCH`, and `DELETE` project writes.
//!
//! Every case drives the real `curved serve` child over a raw loopback socket
//! against a freshly migrated throwaway database, exactly like `http_reads.rs`,
//! so the assertions pin the bytes a browser sees: the project envelope, the
//! all-zero progress block, the archive/restore timestamp, the delete cascade,
//! and Node's exact validation and duplicate messages.
//!
//! Timestamps are normalized to `<timestamp>` by [`assert_json`], the same way
//! the parity harness treats Node's ISO strings.

mod http_support;

use http_support::*;
use serde_json::{Value, json};

/// Sends one JSON request; the body (and content type) is omitted when absent.
fn send(
    server: &Server,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    body: Option<&str>,
) -> HttpResponse {
    let mut headers = Vec::new();
    if let Some(value) = authorization {
        headers.push(("Authorization", value));
    }
    if body.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    server.request(method, path, &headers, body.map(str::as_bytes))
}

fn human_call(server: &Server, method: &str, path: &str, body: &str) -> HttpResponse {
    let authorization = bearer(UI_TOKEN);
    send(server, method, path, Some(&authorization), Some(body))
}

fn agent_call(server: &Server, token: &str, method: &str, path: &str, body: &str) -> HttpResponse {
    let authorization = bearer(token);
    send(server, method, path, Some(&authorization), Some(body))
}

fn forbidden(message: &str) -> Value {
    json!({"error": {"code": "forbidden_transition", "message": message}})
}

fn validation(message: &str) -> Value {
    json!({"error": {"code": "validation", "message": message}})
}

fn not_found(message: &str) -> Value {
    json!({"error": {"code": "not_found", "message": message}})
}

#[allow(clippy::too_many_arguments)]
fn project_json(
    id: i32,
    key: &str,
    name: &str,
    summary: &str,
    description: &str,
    status: &str,
    priority: Option<i32>,
    start_date: Option<&str>,
    target_date: Option<&str>,
    archived: bool,
    next_number: i32,
    progress: Value,
) -> Value {
    let archived_at = if archived {
        Value::String("<timestamp>".to_owned())
    } else {
        Value::Null
    };
    json!({
        "id": id,
        "key": key,
        "name": name,
        "summary": summary,
        "description": description,
        "status": status,
        "priority": priority,
        "startDate": start_date,
        "targetDate": target_date,
        "archivedAt": archived_at,
        "nextNumber": next_number,
        "createdAt": "<timestamp>",
        "updatedAt": "<timestamp>",
        "progress": progress
    })
}

fn progress(
    total: i64,
    done: i64,
    backlog: i64,
    todo: i64,
    in_progress: i64,
    in_review: i64,
    done_count: i64,
) -> Value {
    json!({
        "total": total,
        "done": done,
        "byStatus": {
            "backlog": backlog,
            "todo": todo,
            "in_progress": in_progress,
            "in_review": in_review,
            "done": done_count
        }
    })
}

fn empty_progress() -> Value {
    progress(0, 0, 0, 0, 0, 0, 0)
}

#[tokio::test]
async fn create_defaults_span_the_request_contract() {
    let db = fresh_db("http_project_writes_create").await;
    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");
    let request_body = r#"{"key":"NEW","name":"New project"}"#;

    // app.ts:476-478 authenticates and then requires a human before the body.
    assert_json(
        &send(&server, "POST", "/api/projects", None, Some(request_body)),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &agent_call(&server, &agent_token, "POST", "/api/projects", request_body),
        403,
        &forbidden("this action is restricted to humans"),
    );

    // Only key and name: status planned, priority/dates empty, unknown members
    // ignored, and progress present with all five zero counters
    // (projects.ts:26-51, repositories/projects.ts:107-140).
    let response = human_call(
        &server,
        "POST",
        "/api/projects",
        r#"{"key":"NEW","name":"New project","bogus":true}"#,
    );
    assert_json(
        &response,
        201,
        &json!({"project": project_json(
            1,
            "NEW",
            "New project",
            "",
            "",
            "planned",
            None,
            None,
            None,
            false,
            1,
            empty_progress(),
        )}),
    );

    // Explicit values and explicit nulls are both parsed by the field helpers.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects",
            r#"{"key":"FULL","name":"Full","summary":"Sum","description":"Desc",
                "status":"in_progress","priority":2,"startDate":"2026-01-02",
                "targetDate":null}"#,
        ),
        201,
        &json!({"project": project_json(
            2,
            "FULL",
            "Full",
            "Sum",
            "Desc",
            "in_progress",
            Some(2),
            Some("2026-01-02"),
            None,
            false,
            1,
            empty_progress(),
        )}),
    );

    // A duplicate key is the repository's `duplicate` service error
    // (projects.ts:51, repositories/projects.ts:131-139).
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects",
            r#"{"key":"NEW","name":"Another"}"#,
        ),
        409,
        &json!({"error": {
            "code": "duplicate",
            "message": "project key \"NEW\" already exists"
        }}),
    );

    // A missing required string is Node's type error, not the use case's.
    assert_json(
        &human_call(&server, "POST", "/api/projects", r#"{"key":"NONAME"}"#),
        400,
        &validation("\"name\" must be a string"),
    );
    // `priority` is an integer or null; a string is rejected by the route.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects",
            r#"{"key":"BAD","name":"Bad","priority":"high"}"#,
        ),
        400,
        &validation("\"priority\" must be an integer"),
    );

    // An empty body reads as `{}`, so `stringField("key")` is the first error.
    assert_json(
        &send(&server, "POST", "/api/projects", Some(&human), None),
        400,
        &validation("\"key\" must be a string"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn patch_distinguishes_absent_from_null_and_reports_progress() {
    let db = fresh_db("http_project_writes_patch").await;
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");
    db.execute(
        "insert into projects (id, key, name, next_number, priority, start_date, target_date)\n\
         overriding system value values\n\
         (1, 'TAC', 'Tactics', 7, 3, '2026-01-01', '2026-02-02');\n\
         insert into issues (id, project_id, number, key, title, status, is_spec, priority)\n\
         overriding system value values\n\
         (1, 1, 1, 'TAC-1', 'Todo work', 'todo', false, 3),\n\
         (2, 1, 2, 'TAC-2', 'Done work', 'done', false, 3),\n\
         (3, 1, 3, 'TAC-3', 'Active work', 'in_progress', false, 3),\n\
         (4, 1, 4, 'TAC-4', 'Review work', 'in_review', false, 3),\n\
         (5, 1, 5, 'TAC-5', 'Waiting work', 'backlog', false, 3),\n\
         (6, 1, 6, 'TAC-6', 'Spec work', 'todo', true, 3);",
    )
    .await
    .expect("seed the project and its issues");

    // The spec row is excluded and done is counted separately, while every
    // status stays in byStatus (repositories/projects.ts:16-25).
    let seeded_progress = progress(5, 1, 1, 1, 1, 1, 1);
    let seeded = |name: &str, priority, start_date, target_date, archived| {
        project_json(
            1,
            "TAC",
            name,
            "",
            "",
            "planned",
            priority,
            start_date,
            target_date,
            archived,
            7,
            seeded_progress.clone(),
        )
    };

    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // The detail resolves auth before the method switch, so a missing
    // credential is a 401 and an agent is rejected before the body is read.
    assert_json(
        &send(&server, "PATCH", "/api/projects/TAC", None, Some("{}")),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "PATCH",
            "/api/projects/TAC",
            r#"{"name":"Agent edit"}"#,
        ),
        403,
        &forbidden("this action is restricted to humans"),
    );

    // The route rejects any `key` member, including null, before the use case
    // looks at the remaining fields (app.ts:559-564).
    for body in [r#"{"key":null}"#, r#"{"key":"OTHER","name":"x"}"#] {
        assert_json(
            &human_call(&server, "PATCH", "/api/projects/TAC", body),
            400,
            &validation("a project key cannot change"),
        );
    }

    // An empty patch is the use case's own validation, after the key check.
    assert_json(
        &human_call(&server, "PATCH", "/api/projects/TAC", "{}"),
        400,
        &validation("at least one project field is required"),
    );

    // Present non-strings, including null for a non-nullable field, are the
    // route's type errors.
    for (body, message) in [
        (r#"{"summary":null}"#, "\"summary\" must be a string"),
        (r#"{"archived":"yes"}"#, "\"archived\" must be a boolean"),
        (r#"{"priority":"high"}"#, "\"priority\" must be an integer"),
    ] {
        assert_json(
            &human_call(&server, "PATCH", "/api/projects/TAC", body),
            400,
            &validation(message),
        );
    }

    // An absent date is unchanged and a supplied one is validated and stored.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/TAC",
            r#"{"name":"Renamed","priority":1,"startDate":"2026-03-04"}"#,
        ),
        200,
        &json!({"project": seeded(
            "Renamed",
            Some(1),
            Some("2026-03-04"),
            Some("2026-02-02"),
            false,
        )}),
    );

    // `null` clears only the nullable fields it names; the untouched start
    // date keeps the previous patch's value.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/TAC",
            r#"{"priority":null,"targetDate":null}"#,
        ),
        200,
        &json!({"project": seeded(
            "Renamed",
            None,
            Some("2026-03-04"),
            None,
            false,
        )}),
    );

    // `archived: true` stamps archivedAt and hides the project from the
    // default list; `archived: false` restores it.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/TAC",
            r#"{"archived":true}"#,
        ),
        200,
        &json!({"project": seeded(
            "Renamed",
            None,
            Some("2026-03-04"),
            None,
            true,
        )}),
    );
    assert_json(
        &server.call("GET", "/api/projects", Some(&human), None),
        200,
        &json!({"projects": []}),
    );
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/TAC",
            r#"{"archived":false}"#,
        ),
        200,
        &json!({"project": seeded(
            "Renamed",
            None,
            Some("2026-03-04"),
            None,
            false,
        )}),
    );
    assert_json(
        &server.call(
            "GET",
            "/api/projects?includeArchived=true",
            Some(&human),
            None,
        ),
        200,
        &json!({"projects": [seeded(
            "Renamed",
            None,
            Some("2026-03-04"),
            None,
            false,
        )]}),
    );

    // An unknown key fails the use case after its field validation.
    assert_json(
        &human_call(&server, "PATCH", "/api/projects/NOPE", r#"{"name":"x"}"#),
        404,
        &not_found("project \"NOPE\" not found"),
    );

    // The method switch still owns every other verb: an authenticated PUT is
    // the constant route 404, not a 405.
    let response = server.call("PUT", "/api/projects/TAC", Some(&human), None);
    assert!(
        response.header("allow").is_none(),
        "PUT /api/projects/TAC carried an Allow header"
    );
    assert_json(&response, 404, &route_not_found());

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn delete_confirms_then_purges_the_project_and_its_children() {
    let db = fresh_db("http_project_writes_delete").await;
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");
    db.execute(
        "insert into projects (id, key, name, next_number)\n\
         overriding system value values (1, 'TAC', 'Tactics', 2);\n\
         insert into issues (id, project_id, number, key, title, status, is_spec, priority)\n\
         overriding system value values\n\
         (1, 1, 1, 'TAC-1', 'Owned work', 'todo', false, 3);\n\
         insert into issue_events (id, issue_id, kind, actor_type, from_status, to_status)\n\
         overriding system value values (1, 1, 'created', 'human', null, 'todo');\n\
         insert into project_features (id, project_id, number, title, status)\n\
         overriding system value values (1, 1, 1, 'Planned work', 'planned');",
    )
    .await
    .expect("seed the project and its children");

    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);

    // Auth, then human-only, then the confirmation string (app.ts:580-590).
    assert_json(
        &send(&server, "DELETE", "/api/projects/TAC", None, Some("{}")),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "DELETE",
            "/api/projects/TAC",
            r#"{"confirmKey":"TAC"}"#,
        ),
        403,
        &forbidden("this action is restricted to humans"),
    );

    // A missing or non-string confirmKey is the field helper's error, whether
    // the body is `{}`, absent entirely, or carries the wrong type.
    for body in [Some("{}"), None, Some(r#"{"confirmKey":1}"#)] {
        assert_json(
            &send(&server, "DELETE", "/api/projects/TAC", Some(&human), body),
            400,
            &validation("\"confirmKey\" must be a string"),
        );
    }

    // A mismatch is rejected before the existence check, so an unknown handle
    // with the right confirmation is a different failure.
    assert_json(
        &human_call(
            &server,
            "DELETE",
            "/api/projects/TAC",
            r#"{"confirmKey":"OTHER"}"#,
        ),
        400,
        &validation("deleting project \"TAC\" requires the same key as confirmKey"),
    );
    // The confirmation is compared before the key is looked up, so an unknown
    // project with the wrong confirmation is still the mismatch.
    assert_json(
        &human_call(
            &server,
            "DELETE",
            "/api/projects/NOPE",
            r#"{"confirmKey":"OTHER"}"#,
        ),
        400,
        &validation("deleting project \"NOPE\" requires the same key as confirmKey"),
    );
    assert_json(
        &human_call(
            &server,
            "DELETE",
            "/api/projects/NOPE",
            r#"{"confirmKey":"NOPE"}"#,
        ),
        404,
        &not_found("project \"NOPE\" not found"),
    );

    let response = human_call(
        &server,
        "DELETE",
        "/api/projects/TAC",
        r#"{"confirmKey":"TAC"}"#,
    );
    assert_eq!(response.status, 204, "unexpected body: {}", response.body);
    assert!(
        response.body.is_empty(),
        "204 must not carry a body: {:?}",
        response.body
    );
    assert!(
        response.header("content-type").is_none(),
        "204 must not declare a content type: {:?}",
        response.headers
    );

    // The cascade is authoritative: no issue, timeline event, or feature row
    // survives the project delete, even though issue_events is append-only
    // outside this transaction (migrations/0010_project_delete.sql).
    db.execute(
        "do $$\n\
         begin\n\
           if exists (select 1 from issues where project_id = 1) then\n\
             raise exception 'issues remain';\n\
           end if;\n\
           if exists (select 1 from issue_events where issue_id = 1) then\n\
             raise exception 'issue events remain';\n\
           end if;\n\
           if exists (select 1 from project_features where project_id = 1) then\n\
             raise exception 'features remain';\n\
           end if;\n\
         end\n\
         $$;",
    )
    .await
    .expect("the project delete cascades to its issues, events, and features");

    // A second delete finds nothing, and the key is free to create again.
    assert_json(
        &human_call(
            &server,
            "DELETE",
            "/api/projects/TAC",
            r#"{"confirmKey":"TAC"}"#,
        ),
        404,
        &not_found("project \"TAC\" not found"),
    );
    assert_json(
        &server.call("GET", "/api/projects/TAC", Some(&human), None),
        404,
        &not_found("project \"TAC\" not found"),
    );
    assert_json(
        &server.call("GET", "/api/projects/TAC/features", Some(&human), None),
        404,
        &not_found("project \"TAC\" not found"),
    );
    assert_json(
        &server.call("GET", "/api/issues?project=TAC", Some(&human), None),
        404,
        &not_found("project \"TAC\" not found"),
    );

    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects",
            r#"{"key":"TAC","name":"Reborn"}"#,
        ),
        201,
        &json!({"project": project_json(
            1,
            "TAC",
            "Reborn",
            "",
            "",
            "planned",
            None,
            None,
            None,
            false,
            1,
            empty_progress(),
        )}),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}
