//! Binary-level contract for `POST /api/issues/:key/review`.
//!
//! Review has its own route because `submit_for_review` keeps the claim and
//! records a `review_submitted` event with the summary, unlike a generic
//! `in_review` transition.

mod http_support;

use http_support::*;
use serde_json::Value;

fn body(response: &HttpResponse) -> Value {
    serde_json::from_str(&response.body)
        .unwrap_or_else(|error| panic!("response was not JSON ({error}): {:?}", response.body))
}

#[tokio::test]
async fn review_route_enforces_agent_auth_ownership_and_summary() {
    let db = fresh_db("http_review").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    let bob = db.seed_agent("bob").await.expect("seed bob");
    db.seed_project("TAC", "Tactics").await.expect("seed TAC");
    db.seed_issue("TAC", 1, "Claimed")
        .await
        .expect("seed TAC-1");
    db.seed_issue("TAC", 2, "Unowned")
        .await
        .expect("seed TAC-2");
    db.execute(
        "update issues set status = 'in_progress', claimed_by = 'alice' where key = 'TAC-1';",
    )
    .await
    .expect("claim TAC-1 for alice");
    let server = Server::start(&db);

    assert_json(
        &send(
            &server,
            "POST",
            "/api/issues/TAC-1/review",
            None,
            Some(r#"{"summary":"Ready"}"#),
        ),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/issues/TAC-1/review",
            r#"{"summary":"Ready"}"#,
        ),
        403,
        &forbidden("this action is restricted to agents"),
    );
    assert_json(
        &agent_call(&server, &alice, "POST", "/api/issues/TAC-1/review", "{}"),
        400,
        &validation("\"summary\" must be a string"),
    );
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-1/review",
            r#"{"summary":"   "}"#,
        ),
        400,
        &validation("review summary must not be empty"),
    );
    assert_json(
        &agent_call(
            &server,
            &bob,
            "POST",
            "/api/issues/TAC-1/review",
            r#"{"summary":"Steal"}"#,
        ),
        403,
        &forbidden("agent \"bob\" may not review issue \"TAC-1\" claimed by \"alice\""),
    );
    assert_json(
        &agent_call(
            &server,
            &alice,
            "POST",
            "/api/issues/TAC-2/review",
            r#"{"summary":"Unowned"}"#,
        ),
        403,
        &forbidden("agent \"alice\" may not review issue \"TAC-2\" claimed by \"null\""),
    );

    let reviewed = agent_call(
        &server,
        &alice,
        "POST",
        "/api/issues/TAC-1/review",
        r#"{"summary":"Ready for review"}"#,
    );
    assert_eq!(reviewed.status, 200, "review failed: {:?}", reviewed.body);
    let reviewed_body = body(&reviewed);
    assert_eq!(reviewed_body["issue"]["key"], "TAC-1");
    assert_eq!(reviewed_body["issue"]["status"], "in_review");
    assert_eq!(reviewed_body["issue"]["claimedBy"], "alice");

    assert_eq!(
        db.issue_state("TAC-1").await.expect("read issue state"),
        ("in_review".to_owned(), Some("alice".to_owned())),
        "review retains the claim"
    );
    assert_eq!(
        db.last_event("TAC-1").await.expect("read last event"),
        (
            "review_submitted".to_owned(),
            "agent".to_owned(),
            Some("in_progress".to_owned()),
            Some("in_review".to_owned()),
            Some("Ready for review".to_owned()),
        )
    );

    // GET on the action path is the constant route 404, not a method error.
    assert_json(
        &send(&server, "GET", "/api/issues/TAC-1/review", None, None),
        404,
        &route_not_found(),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}
