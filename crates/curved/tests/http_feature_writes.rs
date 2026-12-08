//! Binary-level contract for the `POST` feature create and `PATCH` feature move.
//!
//! Like the other HTTP suites, every case starts the real `curved serve` binary
//! against a freshly migrated throwaway database and speaks HTTP/1.1 over a raw
//! loopback socket. The assertions cover per-project numbering, the planned
//! default, agent-created features, the human-only move, the closed
//! planned/in_progress/done graph, and the route-shape 404s that precede auth.

mod http_support;

use http_support::*;
use serde_json::{Value, json};

fn illegal_transition(message: &str) -> Value {
    json!({"error": {"code": "illegal_transition", "message": message}})
}

#[allow(clippy::too_many_arguments)]
fn feature_json(
    id: i32,
    project_id: i32,
    project_key: &str,
    number: i32,
    title: &str,
    description: &str,
    status: &str,
    transitions: &[&str],
) -> Value {
    json!({
        "id": id,
        "projectId": project_id,
        "projectKey": project_key,
        "number": number,
        "title": title,
        "description": description,
        "status": status,
        "allowedTransitions": transitions,
        "createdAt": "<timestamp>",
        "updatedAt": "<timestamp>"
    })
}

#[tokio::test]
async fn create_numbers_per_project_starts_planned_and_allows_agents() {
    let db = fresh_db("http_feature_writes_create").await;
    db.execute(
        "insert into projects (id, key, name, next_number)\n\
         overriding system value values\n\
         (1, 'AAA', 'Alpha', 1),\n\
         (2, 'BBB', 'Beta', 1);",
    )
    .await
    .expect("seed two projects");

    let server = Server::start(&db);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");

    // The collection authenticates before reading the body, and both humans
    // and agents may plan a feature (app.ts:508-519, features.ts:50-69).
    assert_json(
        &send(
            &server,
            "POST",
            "/api/projects/AAA/features",
            None,
            Some(r#"{"title":"First"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );

    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects/AAA/features",
            r#"{"title":"First feature"}"#,
        ),
        201,
        &json!({"feature": feature_json(
            1,
            1,
            "AAA",
            1,
            "First feature",
            "",
            "planned",
            &["in_progress"],
        )}),
    );

    // Numbering is per project: the second AAA feature follows the first.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects/AAA/features",
            r#"{"title":"Second feature","description":"Details"}"#,
        ),
        201,
        &json!({"feature": feature_json(
            2,
            1,
            "AAA",
            2,
            "Second feature",
            "Details",
            "planned",
            &["in_progress"],
        )}),
    );

    // Titles are trimmed before storage (validation.ts:281-287).
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects/AAA/features",
            r#"{"title":"  Spaced title  "}"#,
        ),
        201,
        &json!({"feature": feature_json(
            3,
            1,
            "AAA",
            3,
            "Spaced title",
            "",
            "planned",
            &["in_progress"],
        )}),
    );

    // A different project starts its own numbering at F1; an agent may create.
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "POST",
            "/api/projects/BBB/features",
            r#"{"title":"Agent plan"}"#,
        ),
        201,
        &json!({"feature": feature_json(
            4,
            2,
            "BBB",
            1,
            "Agent plan",
            "",
            "planned",
            &["in_progress"],
        )}),
    );

    // Type checks precede the use case, so a missing title is the route's
    // exact string error.
    assert_json(
        &human_call(&server, "POST", "/api/projects/AAA/features", "{}"),
        400,
        &validation("\"title\" must be a string"),
    );

    // An unknown project is the use case's not-found after field validation.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects/ZZZ/features",
            r#"{"title":"Orphan"}"#,
        ),
        404,
        &not_found("project \"ZZZ\" not found"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn move_is_human_only_and_follows_the_closed_graph() {
    let db = fresh_db("http_feature_writes_move").await;
    db.execute(
        "insert into projects (id, key, name, next_number)\n\
         overriding system value values (1, 'AAA', 'Alpha', 1);",
    )
    .await
    .expect("seed the project");

    let server = Server::start(&db);
    let human = bearer(UI_TOKEN);
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");

    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/projects/AAA/features",
            r#"{"title":"Feature one"}"#,
        ),
        201,
        &json!({"feature": feature_json(
            1,
            1,
            "AAA",
            1,
            "Feature one",
            "",
            "planned",
            &["in_progress"],
        )}),
    );

    // Before auth: a non-PATCH verb, a non-numeric/zero/negative number, a
    // trailing empty segment, and an extra segment are all the constant 404
    // (app.ts:522-543). A 405 with Allow would mean the method was checked
    // after authentication instead.
    for (method, path) in [
        ("GET", "/api/projects/AAA/features/1"),
        ("PUT", "/api/projects/AAA/features/1"),
        ("DELETE", "/api/projects/AAA/features/1"),
        ("PATCH", "/api/projects/AAA/features/abc"),
        ("PATCH", "/api/projects/AAA/features/0"),
        ("PATCH", "/api/projects/AAA/features/-1"),
        ("PATCH", "/api/projects/AAA/features/"),
        ("PATCH", "/api/projects/AAA/features/1/extra"),
        ("GET", "/api/projects/AAA/features/1/extra"),
    ] {
        let response = send(&server, method, path, None, None);
        assert!(
            response.header("allow").is_none(),
            "{method} {path} carried an Allow header"
        );
        assert_json(&response, 404, &route_not_found());
    }

    // A valid shape resolves auth before the human check and the body.
    assert_json(
        &send(
            &server,
            "PATCH",
            "/api/projects/AAA/features/1",
            None,
            Some(r#"{"status":"in_progress"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &agent_call(
            &server,
            &agent_token,
            "PATCH",
            "/api/projects/AAA/features/1",
            r#"{"status":"in_progress"}"#,
        ),
        403,
        &forbidden("this action is restricted to humans"),
    );
    // The rejected agent move left the feature alone.
    assert_json(
        &server.call("GET", "/api/projects/AAA/features", Some(&human), None),
        200,
        &json!({"features": [feature_json(
            1,
            1,
            "AAA",
            1,
            "Feature one",
            "",
            "planned",
            &["in_progress"],
        )]}),
    );

    // The status field is a required string, then a closed-set value.
    for (body, message) in [
        ("{}", "\"status\" must be a string"),
        (r#"{"status":1}"#, "\"status\" must be a string"),
    ] {
        assert_json(
            &human_call(&server, "PATCH", "/api/projects/AAA/features/1", body),
            400,
            &validation(message),
        );
    }
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/AAA/features/1",
            r#"{"status":"bogus"}"#,
        ),
        400,
        &validation("feature status \"bogus\" must be one of: planned, in_progress, done"),
    );

    // planned -> done skips a step, and planned -> planned is not an edge in
    // the closed graph; both are `illegal_transition` 409s.
    for status in ["done", "planned"] {
        assert_json(
            &human_call(
                &server,
                "PATCH",
                "/api/projects/AAA/features/1",
                &format!(r#"{{"status":"{status}"}}"#),
            ),
            409,
            &illegal_transition(&format!(
                "feature F1 cannot move from \"planned\" to \"{status}\""
            )),
        );
    }

    // The legal edges, each returning the recomputed transitions for the
    // viewer (features.ts:118-140, repositories/features.ts:120-133).
    let moves = [
        ("in_progress", &["planned", "done"][..]),
        ("planned", &["in_progress"][..]),
        ("in_progress", &["planned", "done"][..]),
        ("done", &["in_progress"][..]),
        ("in_progress", &["planned", "done"][..]),
    ];
    for (status, transitions) in moves {
        assert_json(
            &human_call(
                &server,
                "PATCH",
                "/api/projects/AAA/features/1",
                &format!(r#"{{"status":"{status}"}}"#),
            ),
            200,
            &json!({"feature": feature_json(
                1,
                1,
                "AAA",
                1,
                "Feature one",
                "",
                status,
                transitions,
            )}),
        );
    }

    // Leading zeros address the same number, since Node tests `/^\d+$/` and
    // compares the parsed value.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/AAA/features/0001",
            r#"{"status":"done"}"#,
        ),
        200,
        &json!({"feature": feature_json(
            1,
            1,
            "AAA",
            1,
            "Feature one",
            "",
            "done",
            &["in_progress"],
        )}),
    );

    // An unknown number in a known project is a feature not-found.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/AAA/features/99",
            r#"{"status":"done"}"#,
        ),
        404,
        &not_found("feature F99 not found in project \"AAA\""),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

/// The feature number goes through `Number(segment)` and
/// `validateFeatureNumber` exactly like Node (`app.ts:522-543`,
/// `validation.ts:311-318`): an unsafe integer is a validation error whose
/// message interpolates the JavaScript number string, while a safe integer
/// above int4 still reaches the column and overflows into the constant 500.
#[tokio::test]
async fn move_numbers_follow_the_node_number_oracle() {
    let db = fresh_db("http_feature_writes_numbers").await;
    db.execute(
        "insert into projects (id, key, name, next_number)\n\
         overriding system value values (1, 'AAA', 'Alpha', 1);",
    )
    .await
    .expect("seed the project");

    let server = Server::start(&db);

    // The route gate accepts any positive decimal, so an unsafe number reaches
    // auth before the use case rejects it.
    assert_json(
        &send(
            &server,
            "PATCH",
            "/api/projects/AAA/features/99999999999999999999999",
            None,
            Some(r#"{"status":"done"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );

    // `Number("99999999999999999999999")` is 1e23, which is not a safe
    // integer; the message carries the JavaScript number string, not the raw
    // segment.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/AAA/features/99999999999999999999999",
            r#"{"status":"done"}"#,
        ),
        400,
        &validation("feature number must be a positive integer, got \"1e+23\""),
    );

    // 2^53 is finite but past `Number.MAX_SAFE_INTEGER`, so it is still the
    // validation error, formatted as the shortest decimal.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/AAA/features/9007199254740992",
            r#"{"status":"done"}"#,
        ),
        400,
        &validation("feature number must be a positive integer, got \"9007199254740992\""),
    );

    // An arbitrarily long digit string overflows to `Infinity`, and
    // `String(Infinity)` is "Infinity".
    let overflow = "9".repeat(400);
    assert_json(
        &human_call(
            &server,
            "PATCH",
            &format!("/api/projects/AAA/features/{overflow}"),
            r#"{"status":"done"}"#,
        ),
        400,
        &validation("feature number must be a positive integer, got \"Infinity\""),
    );

    // 3_000_000_000 is a safe integer, so validation passes and the int4 bind
    // overflows into the constant internal body.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/AAA/features/3000000000",
            r#"{"status":"done"}"#,
        ),
        500,
        &json!({"error": {"code": "internal", "message": "Internal server error"}}),
    );

    // The largest int4 number passes through to the lookup and is a plain
    // feature not-found in the known project.
    assert_json(
        &human_call(
            &server,
            "PATCH",
            "/api/projects/AAA/features/2147483647",
            r#"{"status":"done"}"#,
        ),
        404,
        &not_found("feature F2147483647 not found in project \"AAA\""),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}
