//! Binary-level contract for `POST /webhooks/github`.
//!
//! Every case drives the real `curved serve` child over a raw loopback socket
//! against a freshly migrated throwaway database, exactly like
//! `http_agent_flow.rs`. The assertions pin the bytes GitHub sees: the
//! constant route 404 for a method mismatch, the 503 before the body is read,
//! the size cap before signature verification, the 401 on a missing or wrong
//! signature, the 400 on malformed JSON, and the ignored/applied envelopes.
//!
//! The moves cover what the git actor may do: In Progress -> In Review on an
//! opened pull request and In Review -> Done on a merged close, with the
//! `status` event body `pull request #<n> <action>` and any existing claim
//! preserved. Drafts, unmerged closes, replays, spec issues, and unknown keys
//! are ignored with no state change.
//!
//! Timestamps are normalized to `<timestamp>` by [`http_support::assert_json`].

mod http_support;

use curved_testing::TestDb;
use http_support::*;
use serde_json::{Value, json};

/// The secret every server in this file is started with, except the blank-secret
/// case.
const SECRET: &str = "test-secret";

const WEBHOOK_PATH: &str = "/webhooks/github";

/// The `WebhookNotConfigured` envelope the route returns for a blank secret.
fn not_configured() -> Value {
    json!({
        "error": {
            "code": "webhook_not_configured",
            "message": "GITHUB_WEBHOOK_SECRET is not configured"
        }
    })
}

/// A fresh database that owns the `WBK` project the move cases seed into.
async fn seeded_db(label: &str) -> TestDb {
    let db = fresh_db(label).await;
    db.seed_project("WBK", "Webhooks")
        .await
        .expect("seed project");
    db.seed_agent("alice").await.expect("seed agent alice");
    db
}

/// A server with the secret `GITHUB_WEBHOOK_SECRET` GitHub would sign against.
fn start(db: &TestDb) -> Server {
    Server::start_with(
        db,
        ServerOptions {
            webhook_secret: Some(SECRET.to_owned()),
            ..ServerOptions::default()
        },
    )
}

/// The minimal `pull_request` payload the handler reads. Both the top-level and
/// nested `number` are set so the event summary is unambiguous.
fn pull_request_payload(
    action: &str,
    number: i64,
    draft: bool,
    merged: bool,
    title: &str,
    head_ref: &str,
) -> String {
    json!({
        "action": action,
        "number": number,
        "pull_request": {
            "action": action,
            "draft": draft,
            "merged": merged,
            "number": number,
            "title": title,
            "head": {"ref": head_ref}
        }
    })
    .to_string()
}

/// Sends one delivery with the given `X-Hub-Signature-256` value (or none).
fn deliver_signed(
    server: &Server,
    event: &str,
    body: &str,
    signature_header: Option<&str>,
) -> HttpResponse {
    let mut headers = vec![
        ("Content-Type", "application/json"),
        ("X-GitHub-Event", event),
    ];
    if let Some(value) = signature_header {
        headers.push(("X-Hub-Signature-256", value));
    }
    server.request("POST", WEBHOOK_PATH, &headers, Some(body.as_bytes()))
}

/// Signs `body` exactly like production: through the binary's own reserved
/// `curved hmac` subcommand, which reads stdin and `GITHUB_WEBHOOK_SECRET` and
/// prints the `sha256=<hex>` header value.
fn signature(secret: &[u8], body: &[u8]) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_curved"))
        .arg("hmac")
        .env(
            "GITHUB_WEBHOOK_SECRET",
            String::from_utf8_lossy(secret).as_ref(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn curved hmac");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(body)
        .expect("write body");
    let output = child.wait_with_output().expect("wait for curved hmac");
    assert!(
        output.status.success(),
        "curved hmac failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("hmac is utf8")
        .trim_end()
        .to_owned()
}

/// Signs `body` with [`SECRET`] and sends it.
fn deliver(server: &Server, event: &str, body: &str) -> HttpResponse {
    let value = signature(SECRET.as_bytes(), body.as_bytes());
    deliver_signed(server, event, body, Some(&value))
}

/// `GET /api/issues/:key` as the human reader, returning the whole timeline.
fn timeline(server: &Server, key: &str) -> Value {
    let authorization = bearer(UI_TOKEN);
    let response = server.call(
        "GET",
        &format!("/api/issues/{key}"),
        Some(&authorization),
        None,
    );
    assert_eq!(
        response.status, 200,
        "GET {key} failed: status {} body {}",
        response.status, response.body
    );
    serde_json::from_str(&response.body).expect("the timeline is JSON")
}

/// The single `git`-actored event on a timeline, failing on zero or many.
fn single_git_event(timeline: &Value) -> &Value {
    let events: Vec<&Value> = timeline["events"]
        .as_array()
        .expect("events is an array")
        .iter()
        .filter(|event| event["actorType"] == "git")
        .collect();
    assert_eq!(
        events.len(),
        1,
        "expected exactly one git event, got {timeline}"
    );
    events[0]
}

/// The number of `git`-actored events on a timeline.
fn git_event_count(timeline: &Value) -> usize {
    timeline["events"]
        .as_array()
        .expect("events is an array")
        .iter()
        .filter(|event| event["actorType"] == "git")
        .count()
}

#[tokio::test]
async fn get_on_the_webhook_path_is_the_constant_route_404() {
    let db = seeded_db("http_webhook_get").await;
    let server = start(&db);

    assert_json(
        &server.call("GET", WEBHOOK_PATH, None, None),
        404,
        &route_not_found(),
    );
}

#[tokio::test]
async fn post_on_the_trailing_slash_is_the_route_404() {
    let db = seeded_db("http_webhook_trailing_slash").await;
    let server = start(&db);
    db.seed_issue("WBK", 13, "Trailing slash target")
        .await
        .expect("seed");
    let body = pull_request_payload(
        "opened",
        13,
        false,
        false,
        "Trailing slash target",
        "feature/WBK-13",
    );
    let value = signature(SECRET.as_bytes(), body.as_bytes());
    let path = format!("{WEBHOOK_PATH}/");
    let response = server.request(
        "POST",
        &path,
        &[
            ("Content-Type", "application/json"),
            ("X-GitHub-Event", "pull_request"),
            ("X-Hub-Signature-256", value.as_str()),
        ],
        Some(body.as_bytes()),
    );
    assert_json(&response, 404, &route_not_found());
    assert_eq!(
        db.issue_state("WBK-13").await.expect("issue state"),
        ("todo".to_owned(), None)
    );
    assert_eq!(git_event_count(&timeline(&server, "WBK-13")), 0);
}

#[tokio::test]
async fn blank_secret_fails_before_body_and_signature() {
    let db = seeded_db("http_webhook_blank_secret").await;

    // A whitespace-only secret is blank: the check runs before the body is
    // parsed, so an invalid body and no signature never reach the 400/401.
    {
        let server = Server::start_with(
            &db,
            ServerOptions {
                webhook_secret: Some("  ".into()),
                ..ServerOptions::default()
            },
        );
        assert_json(
            &deliver_signed(&server, "pull_request", "{", None),
            503,
            &not_configured(),
        );
    }

    // An unset `GITHUB_WEBHOOK_SECRET` is the same blank state.
    {
        let server = Server::start_with(&db, ServerOptions::default());
        assert_json(
            &deliver_signed(&server, "pull_request", "{", None),
            503,
            &not_configured(),
        );
    }
}

#[tokio::test]
async fn oversize_body_fails_before_signature() {
    let db = seeded_db("http_webhook_oversize").await;
    let server = start(&db);

    // One byte past 1 MiB of ASCII: the cap is the UTF-16 length, so this is
    // rejected before the missing signature is examined.
    let body = "a".repeat(1_048_577);
    let response = server.request(
        "POST",
        WEBHOOK_PATH,
        &[("Content-Type", "application/json")],
        Some(body.as_bytes()),
    );
    assert_json(
        &response,
        400,
        &validation("request body must be at most 1 MiB"),
    );
}

#[tokio::test]
async fn missing_or_wrong_signature_is_a_401() {
    let db = seeded_db("http_webhook_signature").await;
    let server = start(&db);
    let body = r#"{"action":"opened","number":1}"#;

    assert_json(
        &deliver_signed(&server, "pull_request", body, None),
        401,
        &not_authenticated("webhook signature mismatch"),
    );
    assert_json(
        &deliver_signed(
            &server,
            "pull_request",
            body,
            Some("sha256=0000000000000000000000000000000000000000000000000000000000000000"),
        ),
        401,
        &not_authenticated("webhook signature mismatch"),
    );
}

#[tokio::test]
async fn malformed_json_after_a_valid_signature_is_a_400() {
    let db = seeded_db("http_webhook_bad_json").await;
    let server = start(&db);

    assert_json(
        &deliver(&server, "pull_request", "{"),
        400,
        &validation("webhook body must be valid JSON"),
    );
}

#[tokio::test]
async fn push_event_is_ignored() {
    let db = seeded_db("http_webhook_push").await;
    let id = db.seed_issue("WBK", 1, "Push target").await.expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_progress', claimed_by = 'alice' where id = {id}"
    ))
    .await
    .expect("move to in_progress");
    let server = start(&db);

    assert_json(
        &deliver(
            &server,
            "push",
            r#"{"ref":"refs/heads/feature/WBK-1","after":"abc"}"#,
        ),
        200,
        &json!({"ok": true, "ignored": true}),
    );
    assert_eq!(
        db.issue_state("WBK-1").await.expect("issue state"),
        ("in_progress".to_owned(), Some("alice".to_owned()))
    );
}

#[tokio::test]
async fn draft_opened_pull_request_is_ignored() {
    let db = seeded_db("http_webhook_draft").await;
    let id = db.seed_issue("WBK", 2, "Draft target").await.expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_progress', claimed_by = 'alice' where id = {id}"
    ))
    .await
    .expect("move to in_progress");
    let server = start(&db);

    let body = pull_request_payload(
        "opened",
        2,
        true,
        false,
        "Draft target",
        "feature/WBK-2-draft",
    );
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true, "ignored": true}),
    );
    assert_eq!(
        db.issue_state("WBK-2").await.expect("issue state"),
        ("in_progress".to_owned(), Some("alice".to_owned()))
    );
    assert_eq!(git_event_count(&timeline(&server, "WBK-2")), 0);
}

#[tokio::test]
async fn unmerged_closed_pull_request_is_ignored() {
    let db = seeded_db("http_webhook_unmerged").await;
    let id = db
        .seed_issue("WBK", 3, "Unmerged target")
        .await
        .expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_progress', claimed_by = 'alice' where id = {id}"
    ))
    .await
    .expect("move to in_progress");
    let server = start(&db);

    let body = pull_request_payload(
        "closed",
        3,
        false,
        false,
        "Unmerged target",
        "feature/WBK-3",
    );
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true, "ignored": true}),
    );
    assert_eq!(
        db.issue_state("WBK-3").await.expect("issue state"),
        ("in_progress".to_owned(), Some("alice".to_owned()))
    );
}

#[tokio::test]
async fn opened_pull_request_moves_in_progress_to_in_review() {
    let db = seeded_db("http_webhook_opened").await;
    let id = db
        .seed_issue("WBK", 7, "Ship the importer")
        .await
        .expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_progress', claimed_by = 'alice' where id = {id}"
    ))
    .await
    .expect("move to in_progress");
    let server = start(&db);

    let body = pull_request_payload(
        "opened",
        7,
        false,
        false,
        "Ship the importer",
        "feature/WBK-7-importer",
    );
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true}),
    );

    let shown = timeline(&server, "WBK-7");
    assert_eq!(shown["issue"]["status"], "in_review");
    assert_eq!(shown["issue"]["claimedBy"], "alice");

    let event = single_git_event(&shown);
    assert_eq!(event["kind"], "status");
    assert_eq!(event["actorType"], "git");
    assert_eq!(event["fromStatus"], "in_progress");
    assert_eq!(event["toStatus"], "in_review");
    assert_eq!(event["body"], "pull request #7 opened");

    assert_eq!(
        db.issue_state("WBK-7").await.expect("issue state"),
        ("in_review".to_owned(), Some("alice".to_owned()))
    );
}

#[tokio::test]
async fn replayed_delivery_is_ignored() {
    let db = seeded_db("http_webhook_replay").await;
    let id = db
        .seed_issue("WBK", 8, "Replay target")
        .await
        .expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_progress', claimed_by = 'alice' where id = {id}"
    ))
    .await
    .expect("move to in_progress");
    let server = start(&db);

    let body = pull_request_payload("opened", 8, false, false, "Replay target", "feature/WBK-8");
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true}),
    );
    // The same delivery again is not a second move: In Review -> In Review is
    // an illegal transition, so the route reports it as ignored.
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true, "ignored": true}),
    );

    let shown = timeline(&server, "WBK-8");
    assert_eq!(shown["issue"]["status"], "in_review");
    assert_eq!(git_event_count(&shown), 1);
}

#[tokio::test]
async fn merged_closed_pull_request_moves_in_review_to_done() {
    let db = seeded_db("http_webhook_merged").await;
    let id = db
        .seed_issue("WBK", 9, "Merged target")
        .await
        .expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_review', claimed_by = 'alice' where id = {id}"
    ))
    .await
    .expect("move to in_review");
    let server = start(&db);

    let body = pull_request_payload("closed", 42, false, true, "Merged target", "feature/WBK-9");
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true}),
    );

    let shown = timeline(&server, "WBK-9");
    assert_eq!(shown["issue"]["status"], "done");
    let event = single_git_event(&shown);
    assert_eq!(event["kind"], "status");
    assert_eq!(event["actorType"], "git");
    assert_eq!(event["fromStatus"], "in_review");
    assert_eq!(event["toStatus"], "done");
    assert_eq!(event["body"], "pull request #42 closed");

    assert_eq!(
        db.issue_state("WBK-9").await.expect("issue state"),
        ("done".to_owned(), Some("alice".to_owned()))
    );
}

#[tokio::test]
async fn spec_issue_is_ignored() {
    let db = seeded_db("http_webhook_spec").await;
    let id = db.seed_issue("WBK", 10, "Spec target").await.expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_progress', is_spec = true where id = {id}"
    ))
    .await
    .expect("make a spec");
    let server = start(&db);

    let body = pull_request_payload("opened", 10, false, false, "Spec target", "feature/WBK-10");
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true, "ignored": true}),
    );

    let shown = timeline(&server, "WBK-10");
    assert_eq!(shown["issue"]["status"], "in_progress");
    assert_eq!(shown["issue"]["isSpec"], json!(true));
    assert_eq!(git_event_count(&shown), 0);
}

#[tokio::test]
async fn title_key_is_used_when_the_ref_has_none() {
    let db = seeded_db("http_webhook_title").await;
    let id = db
        .seed_issue("WBK", 11, "Title target")
        .await
        .expect("seed");
    db.execute(&format!(
        "update issues set status = 'in_progress', claimed_by = 'alice' where id = {id}"
    ))
    .await
    .expect("move to in_progress");
    let server = start(&db);

    let body = pull_request_payload(
        "opened",
        11,
        false,
        false,
        "WBK-11 tidy the importer",
        "feature/cleanup",
    );
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true}),
    );

    let shown = timeline(&server, "WBK-11");
    assert_eq!(shown["issue"]["status"], "in_review");
    let event = single_git_event(&shown);
    assert_eq!(event["body"], "pull request #11 opened");
}

#[tokio::test]
async fn unknown_key_is_ignored() {
    let db = seeded_db("http_webhook_unknown").await;
    let _id = db.seed_issue("WBK", 12, "Known issue").await.expect("seed");
    let server = start(&db);

    let body = pull_request_payload(
        "opened",
        13,
        false,
        false,
        "No such issue",
        "feature/WBK-999",
    );
    assert_json(
        &deliver(&server, "pull_request", &body),
        200,
        &json!({"ok": true, "ignored": true}),
    );
    assert_eq!(
        db.issue_state("WBK-12").await.expect("issue state"),
        ("todo".to_owned(), None)
    );
}
