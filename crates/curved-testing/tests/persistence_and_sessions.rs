//! Persistence and authentication integration tests against real Postgres.
//!
//! Covers browser sessions, WebAuthn challenges, passkeys and their use cases,
//! GitHub webhook mappings, the append-only history and claim-fence invariants,
//! and the LISTEN/NOTIFY event hub. Every test creates and drops its own
//! throwaway `curved_test_*` database.

use std::sync::Arc;
use std::time::Duration;

use curved_application::ports::{
    AppendIssueEventInput, AuthenticationVerification, ConsumeWebAuthnChallengeInput,
    CreateAuthSessionInput, CreatePasskeyInput, CreateWebAuthnChallengeInput, EventHub, PortError,
    SessionMethod, Store, TokenCodec, WebAuthnChallengeKind, WebAuthnConfig, WebAuthnEngine,
};
use curved_application::use_cases::agents::create_agent;
use curved_application::use_cases::github::apply_pull_request_event;
use curved_application::use_cases::issues::{
    CreateIssueInput, MoveIssueInput, create_issue, get_issue, get_issue_timeline, move_issue,
};
use curved_application::use_cases::passkeys::{
    FinishPasskeyLoginInput, FinishPasskeyRegistrationInput, delete_passkey, finish_passkey_login,
    finish_passkey_registration, list_passkeys, passkeys_available, start_passkey_login,
    start_passkey_registration,
};
use curved_application::use_cases::projects::{
    CreateProjectInput, DeleteProjectInput, create_project, delete_project,
};
use curved_application::use_cases::queue::{ClaimNextOptions, claim_next};
use curved_application::use_cases::sessions::{
    CreateSessionInput, SESSION_MAX_AGE_SECONDS, create_session, delete_session,
};
use curved_crypto::Sha256TokenCodec;
use curved_domain::{ActorType, ErrorCode, EventKind, PasskeyDeviceType, Status};
use curved_postgres::bind::PgPorts;
use curved_postgres::db::{PgStore, connect_lazy};
use curved_postgres::event_hub::PgEventHub;
use curved_testing::TestDb;
use curved_testing::support::{FAKE_CREDENTIAL_ID, FakeWebAuthn, service_error};
use serde_json::{Value, json};
use sqlx::types::chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

/// A throwaway database plus the collaborators every test needs.
struct Fixture {
    db: TestDb,
    pool: PgPool,
    tokens: Arc<dyn TokenCodec>,
    fake: Arc<FakeWebAuthn>,
}

impl Fixture {
    async fn new(prefix: &str) -> Self {
        let db = TestDb::create(prefix).await.expect("create test database");
        let pool = connect_lazy(db.url()).expect("lazy pool");
        Self {
            db,
            pool,
            tokens: Arc::new(Sha256TokenCodec::new()),
            fake: Arc::new(FakeWebAuthn::new()),
        }
    }

    fn store(&self) -> PgStore {
        PgStore::pool(self.pool.clone(), Arc::clone(&self.tokens))
    }

    fn ports(&self) -> PgPorts {
        let webauthn: Arc<dyn WebAuthnEngine> = self.fake.clone();
        PgPorts::new(self.pool.clone(), Arc::clone(&self.tokens), None, webauthn)
    }

    async fn close(self) {
        self.pool.close().await;
        self.db.drop().await.expect("drop test database");
    }
}

fn webauthn_config() -> WebAuthnConfig {
    WebAuthnConfig {
        rp_id: "localhost".to_owned(),
        origins: vec!["http://localhost".to_owned()],
    }
}

fn issue_input(project: &str, title: &str, status: &str, spec: bool) -> CreateIssueInput {
    CreateIssueInput {
        project: project.to_owned(),
        title: title.to_owned(),
        description: None,
        priority: None,
        status: Some(status.to_owned()),
        parent: None,
        spec,
        feature: None,
        actor: None,
    }
}

async fn seed_project(store: &dyn Store, key: &str) {
    create_project(
        store,
        CreateProjectInput {
            key: key.to_owned(),
            name: format!("{key} project"),
            ..Default::default()
        },
    )
    .await
    .expect("create project");
}

fn passkey_input(id: &str, nickname: &str, rp_id: &str) -> CreatePasskeyInput {
    CreatePasskeyInput {
        id: id.to_owned(),
        public_key: vec![1, 2, 3],
        counter: 0,
        transports: vec!["internal".to_owned()],
        device_type: PasskeyDeviceType::SingleDevice,
        backed_up: false,
        nickname: nickname.to_owned(),
        rp_id: rp_id.to_owned(),
    }
}

fn assert_sqlstate(error: sqlx::Error, code: &str, constraint: Option<&str>) {
    let database = error
        .as_database_error()
        .unwrap_or_else(|| panic!("expected a database error, got {error}"));
    assert_eq!(database.code().as_deref(), Some(code), "{error}");
    if let Some(expected) = constraint {
        assert_eq!(database.constraint(), Some(expected), "{error}");
    }
}

async fn count(conn: &mut PgConnection, table: &str) -> i64 {
    sqlx::query_scalar(&format!("select count(*) from {table}"))
        .fetch_one(&mut *conn)
        .await
        .expect("count rows")
}

#[tokio::test]
async fn sessions_create_find_delete_and_expiry() {
    let fixture = Fixture::new("sessions").await;
    let store = fixture.store();

    let created = create_session(
        &store,
        CreateSessionInput {
            method: SessionMethod::Token,
            credential_id: None,
        },
    )
    .await
    .expect("create session");
    assert_eq!(created.cookie_value.len(), 32);
    assert!(!created.cookie_value.starts_with("crv_"));

    // Thirty days, matching the cookie lifetime.
    let expected = Utc::now().timestamp() + SESSION_MAX_AGE_SECONDS;
    assert!(
        (created.expires_at.timestamp() - expected).abs() <= 5,
        "expiry {} is not about thirty days from now",
        created.expires_at
    );

    let token_hash = fixture.tokens.hash(&created.cookie_value);
    assert_eq!(token_hash.len(), 64);
    let record = store
        .sessions()
        .find_by_token_hash(&token_hash)
        .await
        .expect("find session")
        .expect("session exists");
    assert_eq!(record.method, SessionMethod::Token);
    assert_eq!(record.credential_id, None);
    assert!(record.created_at <= record.expires_at);

    delete_session(&store, Some(&created.cookie_value))
        .await
        .expect("delete session");
    assert!(
        store
            .sessions()
            .find_by_token_hash(&token_hash)
            .await
            .expect("find after delete")
            .is_none()
    );

    // A missing cookie is a no-op and leaves rows alone.
    let kept = create_session(
        &store,
        CreateSessionInput {
            method: SessionMethod::Token,
            credential_id: None,
        },
    )
    .await
    .expect("create session");
    let kept_hash = fixture.tokens.hash(&kept.cookie_value);
    delete_session(&store, None).await.expect("no-op logout");
    assert!(
        store
            .sessions()
            .find_by_token_hash(&kept_hash)
            .await
            .expect("find kept")
            .is_some()
    );

    // Expired rows are never returned and are swept on the next login.
    let mut conn = fixture.db.connect().await.expect("connect");
    sqlx::query(
        "insert into auth_sessions (token_hash, method, credential_id, created_at, expires_at)
         values ($1, 'token', null, now() - interval '2 days', now() - interval '1 day')",
    )
    .bind("e".repeat(64))
    .execute(&mut conn)
    .await
    .expect("insert expired session");
    let expired_hash = "e".repeat(64);
    assert!(
        store
            .sessions()
            .find_by_token_hash(&expired_hash)
            .await
            .expect("find expired")
            .is_none()
    );

    let future: DateTime<Utc> = sqlx::query_scalar("select now() + interval '1 hour'")
        .fetch_one(&mut conn)
        .await
        .expect("future time");
    store
        .sessions()
        .create(CreateAuthSessionInput {
            token_hash: "f".repeat(64),
            method: SessionMethod::Token,
            credential_id: None,
            expires_at: future,
        })
        .await
        .expect("create valid session");
    store
        .sessions()
        .delete_expired(Utc::now())
        .await
        .expect("delete expired");
    assert!(
        store
            .sessions()
            .find_by_token_hash(&expired_hash)
            .await
            .expect("find swept")
            .is_none()
    );
    assert!(
        store
            .sessions()
            .find_by_token_hash(&"f".repeat(64))
            .await
            .expect("find future")
            .is_some()
    );

    // create_session also sweeps expired rows before inserting.
    sqlx::query(
        "insert into auth_sessions (token_hash, method, credential_id, created_at, expires_at)
         values ($1, 'token', null, now() - interval '2 days', now() - interval '1 day')",
    )
    .bind("1".repeat(64))
    .execute(&mut conn)
    .await
    .expect("insert stale session");
    create_session(
        &store,
        CreateSessionInput {
            method: SessionMethod::Token,
            credential_id: None,
        },
    )
    .await
    .expect("create after stale");
    assert!(
        store
            .sessions()
            .find_by_token_hash(&"1".repeat(64))
            .await
            .expect("find stale")
            .is_none()
    );
    assert_eq!(count(&mut conn, "auth_sessions").await, 3);

    drop(conn);
    fixture.close().await;
}

#[tokio::test]
async fn challenges_are_one_shot_kind_scoped_and_expire() {
    let fixture = Fixture::new("challenges").await;
    let store = fixture.store();
    let mut conn = fixture.db.connect().await.expect("connect");
    let future: DateTime<Utc> = sqlx::query_scalar("select now() + interval '5 minutes'")
        .fetch_one(&mut conn)
        .await
        .expect("future time");

    store
        .challenges()
        .create(CreateWebAuthnChallengeInput {
            id: "reg-1".to_owned(),
            challenge: "challenge-value".to_owned(),
            kind: WebAuthnChallengeKind::Registration,
            expires_at: future,
        })
        .await
        .expect("create challenge");

    // A challenge of another kind is not consumed by the wrong ceremony.
    assert_eq!(
        store
            .challenges()
            .consume(ConsumeWebAuthnChallengeInput {
                id: "reg-1".to_owned(),
                kind: WebAuthnChallengeKind::Authentication,
                now: Utc::now(),
            })
            .await
            .expect("wrong kind"),
        None
    );
    assert_eq!(
        store
            .challenges()
            .consume(ConsumeWebAuthnChallengeInput {
                id: "reg-1".to_owned(),
                kind: WebAuthnChallengeKind::Registration,
                now: Utc::now(),
            })
            .await
            .expect("matching kind")
            .as_deref(),
        Some("challenge-value")
    );
    // Consumed exactly once.
    assert_eq!(
        store
            .challenges()
            .consume(ConsumeWebAuthnChallengeInput {
                id: "reg-1".to_owned(),
                kind: WebAuthnChallengeKind::Registration,
                now: Utc::now(),
            })
            .await
            .expect("second consume"),
        None
    );

    // Expired challenges cannot be consumed and are swept explicitly.
    let past: DateTime<Utc> = sqlx::query_scalar("select now() - interval '1 minute'")
        .fetch_one(&mut conn)
        .await
        .expect("past time");
    store
        .challenges()
        .create(CreateWebAuthnChallengeInput {
            id: "expired".to_owned(),
            challenge: "old".to_owned(),
            kind: WebAuthnChallengeKind::Authentication,
            expires_at: past,
        })
        .await
        .expect("create expired");
    store
        .challenges()
        .create(CreateWebAuthnChallengeInput {
            id: "live".to_owned(),
            challenge: "live".to_owned(),
            kind: WebAuthnChallengeKind::Authentication,
            expires_at: future,
        })
        .await
        .expect("create live");

    assert_eq!(
        store
            .challenges()
            .consume(ConsumeWebAuthnChallengeInput {
                id: "expired".to_owned(),
                kind: WebAuthnChallengeKind::Authentication,
                now: Utc::now(),
            })
            .await
            .expect("consume expired"),
        None
    );
    store
        .challenges()
        .delete_expired(Utc::now())
        .await
        .expect("sweep expired");
    assert_eq!(count(&mut conn, "webauthn_challenges").await, 1);
    assert_eq!(
        store
            .challenges()
            .consume(ConsumeWebAuthnChallengeInput {
                id: "live".to_owned(),
                kind: WebAuthnChallengeKind::Authentication,
                now: Utc::now(),
            })
            .await
            .expect("consume live")
            .as_deref(),
        Some("live")
    );

    drop(conn);
    fixture.close().await;
}

#[tokio::test]
async fn passkeys_register_list_availability_and_delete() {
    let fixture = Fixture::new("passkeys").await;
    let store = fixture.store();
    let ports = fixture.ports();
    let config = webauthn_config();

    let start = start_passkey_registration(&ports, &config)
        .await
        .expect("start registration");
    assert!(!start.challenge_id.is_empty());
    assert_eq!(
        start.options.get("challenge").and_then(Value::as_str),
        Some("challenge-1")
    );

    let summary = finish_passkey_registration(
        &ports,
        &config,
        FinishPasskeyRegistrationInput {
            challenge_id: start.challenge_id.clone(),
            nickname: "Phone".to_owned(),
            response: json!({}),
        },
    )
    .await
    .expect("finish registration");
    assert_eq!(summary.id, FAKE_CREDENTIAL_ID);
    assert_eq!(summary.nickname, "Phone");
    assert_eq!(summary.device_type, PasskeyDeviceType::SingleDevice);
    assert!(!summary.backed_up);
    assert_eq!(summary.rp_id.as_deref(), Some("localhost"));
    assert!(summary.usable);
    assert!(summary.created_at.ends_with('Z'));
    assert_eq!(summary.last_used_at, None);

    // The same challenge cannot be replayed.
    let replay = finish_passkey_registration(
        &ports,
        &config,
        FinishPasskeyRegistrationInput {
            challenge_id: start.challenge_id,
            nickname: "Phone 2".to_owned(),
            response: json!({}),
        },
    )
    .await
    .expect_err("challenge consumed");
    let replay = service_error(&replay).expect("service error");
    assert_eq!(replay.code, ErrorCode::Validation);
    assert!(replay.message.contains("challenge is missing or expired"));

    // Another domain and a legacy row (null RP ID) are never usable here.
    store
        .passkeys()
        .create(passkey_input(
            "cred-old",
            "Old laptop",
            "old-domain.example",
        ))
        .await
        .expect("other-domain passkey");
    let mut conn = fixture.db.connect().await.expect("connect");
    sqlx::query(
        "insert into passkey_credentials
           (id, public_key, counter, transports, device_type, backed_up, nickname, rp_id)
         values ('cred-legacy', $1, 0, array['internal'], 'singleDevice', false, 'Legacy', null)",
    )
    .bind(vec![4u8, 5, 6])
    .execute(&mut conn)
    .await
    .expect("legacy passkey");

    let listed = list_passkeys(&store, "localhost").await.expect("list");
    assert_eq!(listed.len(), 3);
    let current = listed
        .iter()
        .find(|entry| entry.id == FAKE_CREDENTIAL_ID)
        .expect("registered passkey");
    assert!(current.usable);
    let other = listed
        .iter()
        .find(|entry| entry.id == "cred-old")
        .expect("other-domain passkey");
    assert!(!other.usable);
    assert_eq!(other.rp_id.as_deref(), Some("old-domain.example"));
    let legacy = listed
        .iter()
        .find(|entry| entry.id == "cred-legacy")
        .expect("legacy passkey");
    assert!(!legacy.usable);
    assert_eq!(legacy.rp_id, None);

    let available = passkeys_available(&store, "localhost")
        .await
        .expect("availability");
    assert!(available.available);
    assert_eq!(available.other_domain, 2);

    delete_passkey(&store, FAKE_CREDENTIAL_ID)
        .await
        .expect("delete passkey");
    assert_eq!(store.passkeys().list().await.expect("list").len(), 2);
    let missing = delete_passkey(&store, "missing")
        .await
        .expect_err("unknown passkey");
    let missing = service_error(&missing).expect("service error");
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(missing.message, "passkey not found");

    drop(conn);
    fixture.close().await;
}

#[tokio::test]
async fn passkey_login_creates_session_and_updates_counter() {
    let fixture = Fixture::new("passkey_login").await;
    let store = fixture.store();
    let ports = fixture.ports();
    let config = webauthn_config();

    store
        .passkeys()
        .create(passkey_input("cred-1", "Phone", "localhost"))
        .await
        .expect("seed passkey");

    fixture
        .fake
        .set_next_authentication(AuthenticationVerification {
            verified: true,
            new_counter: 5,
        })
        .await;

    let start = start_passkey_login(&ports, &config)
        .await
        .expect("start login");
    assert!(!start.challenge_id.is_empty());
    assert_eq!(start.options.get("hints"), Some(&json!(["client-device"])));
    assert_eq!(
        start.options.get("challenge").and_then(Value::as_str),
        Some("challenge-1")
    );

    let session = finish_passkey_login(
        &ports,
        &config,
        FinishPasskeyLoginInput {
            challenge_id: start.challenge_id.clone(),
            response: json!({ "id": "cred-1" }),
        },
    )
    .await
    .expect("finish login");
    assert_eq!(session.cookie_value.len(), 32);

    let token_hash = fixture.tokens.hash(&session.cookie_value);
    let record = store
        .sessions()
        .find_by_token_hash(&token_hash)
        .await
        .expect("find session")
        .expect("passkey session");
    assert_eq!(record.method, SessionMethod::Passkey);
    assert_eq!(record.credential_id.as_deref(), Some("cred-1"));

    let updated = store
        .passkeys()
        .find_by_id("cred-1")
        .await
        .expect("find passkey")
        .expect("passkey row");
    assert_eq!(updated.counter, 5);
    assert!(updated.last_used_at.is_some());

    // The authentication challenge is consumed exactly once.
    let reuse = finish_passkey_login(
        &ports,
        &config,
        FinishPasskeyLoginInput {
            challenge_id: start.challenge_id,
            response: json!({ "id": "cred-1" }),
        },
    )
    .await
    .expect_err("challenge reuse");
    let reuse = service_error(&reuse).expect("service error");
    assert_eq!(reuse.code, ErrorCode::NotAuthenticated);
    assert!(reuse.message.contains("challenge is missing or expired"));

    // A credential registered for another domain cannot sign in here.
    store
        .passkeys()
        .create(passkey_input(
            "cred-old",
            "Old laptop",
            "old-domain.example",
        ))
        .await
        .expect("other-domain passkey");
    let mut conn = fixture.db.connect().await.expect("connect");
    let sessions_before = count(&mut conn, "auth_sessions").await;
    let other = start_passkey_login(&ports, &config)
        .await
        .expect("start second login");
    let rejected = finish_passkey_login(
        &ports,
        &config,
        FinishPasskeyLoginInput {
            challenge_id: other.challenge_id.clone(),
            response: json!({ "id": "cred-old" }),
        },
    )
    .await
    .expect_err("wrong domain");
    let rejected = service_error(&rejected).expect("service error");
    assert_eq!(rejected.code, ErrorCode::NotAuthenticated);
    assert_eq!(rejected.message, "passkey sign-in failed");
    assert_eq!(count(&mut conn, "auth_sessions").await, sessions_before);

    // Retrying the same challenge fails because it was consumed.
    let retry = finish_passkey_login(
        &ports,
        &config,
        FinishPasskeyLoginInput {
            challenge_id: other.challenge_id,
            response: json!({ "id": "cred-old" }),
        },
    )
    .await
    .expect_err("consumed challenge");
    let retry = service_error(&retry).expect("service error");
    assert_eq!(retry.code, ErrorCode::NotAuthenticated);
    assert!(retry.message.contains("challenge is missing or expired"));

    drop(conn);
    fixture.close().await;
}

fn pr_payload(
    action: &str,
    merged: bool,
    draft: Option<bool>,
    title: &str,
    head_ref: Option<&str>,
) -> Value {
    let mut pull_request = serde_json::Map::new();
    pull_request.insert("number".to_owned(), json!(7));
    pull_request.insert("title".to_owned(), json!(title));
    pull_request.insert("merged".to_owned(), json!(merged));
    if let Some(draft) = draft {
        pull_request.insert("draft".to_owned(), json!(draft));
    }
    if let Some(head_ref) = head_ref {
        pull_request.insert("head".to_owned(), json!({ "ref": head_ref }));
    }
    json!({
        "action": action,
        "number": 7,
        "pull_request": Value::Object(pull_request),
    })
}

async fn status_events(store: &dyn Store, key: &str) -> Vec<curved_domain::IssueEvent> {
    get_issue_timeline(store, key, None, None)
        .await
        .expect("timeline")
        .events
        .into_iter()
        .filter(|event| event.kind == EventKind::Status)
        .collect()
}

#[tokio::test]
async fn github_webhook_maps_pull_request_actions() {
    let fixture = Fixture::new("github").await;
    let store = fixture.store();
    let ports = fixture.ports();
    seed_project(&store, "TAC").await;

    let opened = create_issue(&ports, issue_input("TAC", "Opened", "in_progress", false))
        .await
        .expect("opened issue");
    let draft = create_issue(&ports, issue_input("TAC", "Draft", "in_progress", false))
        .await
        .expect("draft issue");
    let ready = create_issue(&ports, issue_input("TAC", "Ready", "in_progress", false))
        .await
        .expect("ready issue");
    let merged = create_issue(&ports, issue_input("TAC", "Merged", "in_review", false))
        .await
        .expect("merged issue");
    let unmerged = create_issue(&ports, issue_input("TAC", "Unmerged", "in_review", false))
        .await
        .expect("unmerged issue");
    let non_pr = create_issue(&ports, issue_input("TAC", "Non PR", "in_progress", false))
        .await
        .expect("non-pr issue");
    let head_wins = create_issue(
        &ports,
        issue_input("TAC", "Head wins", "in_progress", false),
    )
    .await
    .expect("head issue");
    let title_only = create_issue(
        &ports,
        issue_input("TAC", "Title wins", "in_progress", false),
    )
    .await
    .expect("title issue");
    let todo = create_issue(&ports, issue_input("TAC", "Todo stays", "todo", false))
        .await
        .expect("todo issue");
    let spec = create_issue(&ports, issue_input("TAC", "Spec plan", "todo", true))
        .await
        .expect("spec issue");

    // opened (non-draft): in_progress -> in_review with a git event.
    let payload = pr_payload(
        "opened",
        false,
        None,
        "TAC-1 support",
        Some("TAC-1-support"),
    );
    let moved = apply_pull_request_event(&ports, Some("pull_request"), &payload)
        .await
        .expect("apply opened")
        .expect("issue moved");
    assert_eq!(moved.key, opened.key);
    assert_eq!(moved.status, Status::InReview);
    let events = status_events(&store, &opened.key).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].actor_type, ActorType::Git);
    assert_eq!(events[0].from_status, Some(Status::InProgress));
    assert_eq!(events[0].to_status, Some(Status::InReview));
    assert_eq!(events[0].body.as_deref(), Some("pull request #7 opened"));

    // Replaying the delivery is ignored without a second event.
    assert!(
        apply_pull_request_event(&ports, Some("pull_request"), &payload)
            .await
            .expect("apply replay")
            .is_none()
    );
    assert_eq!(status_events(&store, &opened.key).await.len(), 1);

    // draft opened and reopened are ignored.
    for action in ["opened", "reopened"] {
        let payload = pr_payload(action, false, Some(true), &draft.key, Some(&draft.key));
        assert!(
            apply_pull_request_event(&ports, Some("pull_request"), &payload)
                .await
                .expect("apply draft")
                .is_none()
        );
    }
    assert_eq!(
        get_issue(&store, &draft.key, None, None)
            .await
            .expect("draft")
            .status,
        Status::InProgress
    );
    assert!(status_events(&store, &draft.key).await.is_empty());

    // ready_for_review moves an in-progress issue.
    let payload = pr_payload(
        "ready_for_review",
        false,
        Some(false),
        &ready.key,
        Some(&ready.key),
    );
    assert!(
        apply_pull_request_event(&ports, Some("pull_request"), &payload)
            .await
            .expect("apply ready")
            .is_some()
    );
    assert_eq!(
        get_issue(&store, &ready.key, None, None)
            .await
            .expect("ready")
            .status,
        Status::InReview
    );
    let events = status_events(&store, &ready.key).await;
    assert_eq!(
        events[0].body.as_deref(),
        Some("pull request #7 ready_for_review")
    );

    // closed + merged moves a reviewing issue to done.
    let payload = pr_payload("closed", true, None, &merged.key, Some(&merged.key));
    assert!(
        apply_pull_request_event(&ports, Some("pull_request"), &payload)
            .await
            .expect("apply merged")
            .is_some()
    );
    assert_eq!(
        get_issue(&store, &merged.key, None, None)
            .await
            .expect("merged")
            .status,
        Status::Done
    );
    let events = status_events(&store, &merged.key).await;
    assert_eq!(events[0].from_status, Some(Status::InReview));
    assert_eq!(events[0].to_status, Some(Status::Done));
    assert_eq!(events[0].body.as_deref(), Some("pull request #7 closed"));

    // closed + unmerged is ignored.
    let payload = pr_payload("closed", false, None, &unmerged.key, Some(&unmerged.key));
    assert!(
        apply_pull_request_event(&ports, Some("pull_request"), &payload)
            .await
            .expect("apply unmerged")
            .is_none()
    );
    assert_eq!(
        get_issue(&store, &unmerged.key, None, None)
            .await
            .expect("unmerged")
            .status,
        Status::InReview
    );

    // A non-pull_request event is ignored even with a key-bearing body.
    assert!(
        apply_pull_request_event(
            &ports,
            Some("push"),
            &json!({ "ref": "refs/heads/TAC-6-non-pr" })
        )
        .await
        .expect("apply push")
        .is_none()
    );
    assert_eq!(
        get_issue(&store, &non_pr.key, None, None)
            .await
            .expect("non pr")
            .status,
        Status::InProgress
    );

    // The head ref wins over a title naming another issue.
    let first = create_issue(&ports, issue_input("TAC", "Second", "in_progress", false))
        .await
        .expect("second issue");
    let payload = pr_payload(
        "opened",
        false,
        None,
        &format!("Add {} support", first.key),
        Some(&head_wins.key),
    );
    let moved = apply_pull_request_event(&ports, Some("pull_request"), &payload)
        .await
        .expect("apply head")
        .expect("head issue moved");
    assert_eq!(moved.key, head_wins.key);
    assert_eq!(
        get_issue(&store, &first.key, None, None)
            .await
            .expect("second")
            .status,
        Status::InProgress
    );

    // The title supplies the key when the head ref is absent.
    let payload = pr_payload(
        "opened",
        false,
        None,
        &format!("Add {} support", title_only.key),
        None,
    );
    let moved = apply_pull_request_event(&ports, Some("pull_request"), &payload)
        .await
        .expect("apply title")
        .expect("title issue moved");
    assert_eq!(moved.key, title_only.key);

    // Opening a pull request does not move a todo issue.
    let payload = pr_payload("opened", false, None, &todo.key, Some(&todo.key));
    assert!(
        apply_pull_request_event(&ports, Some("pull_request"), &payload)
            .await
            .expect("apply todo")
            .is_none()
    );
    assert_eq!(
        get_issue(&store, &todo.key, None, None)
            .await
            .expect("todo")
            .status,
        Status::Todo
    );

    // A spec is skipped before any move, so no event is recorded.
    move_issue(
        &ports,
        MoveIssueInput {
            key: spec.key.clone(),
            to: "in_progress".to_owned(),
            actor: Some("human".to_owned()),
            agent: None,
            body: None,
        },
    )
    .await
    .expect("move spec");
    let before = store.events().list(spec.id).await.expect("spec events");
    let payload = pr_payload(
        "opened",
        false,
        None,
        "opened",
        Some(&format!("{}-spec-plan", spec.key)),
    );
    assert!(
        apply_pull_request_event(&ports, Some("pull_request"), &payload)
            .await
            .expect("apply spec")
            .is_none()
    );
    assert_eq!(
        get_issue(&store, &spec.key, None, None)
            .await
            .expect("spec")
            .status,
        Status::InProgress
    );
    let after = store.events().list(spec.id).await.expect("spec events");
    assert_eq!(after.len(), before.len());

    fixture.close().await;
}

#[tokio::test]
async fn issue_events_reject_mutation_but_project_delete_purges_history() {
    let fixture = Fixture::new("history").await;
    let store = fixture.store();
    let ports = fixture.ports();
    seed_project(&store, "TAC").await;
    let issue = create_issue(&ports, issue_input("TAC", "Event target", "backlog", false))
        .await
        .expect("create issue");

    let comment = store
        .events()
        .append(AppendIssueEventInput {
            issue_id: issue.id,
            kind: EventKind::Comment,
            actor_type: ActorType::Human,
            from_status: None,
            to_status: None,
            body: Some("original".to_owned()),
        })
        .await
        .expect("append comment");

    let mut conn = fixture.db.connect().await.expect("connect");

    let update = sqlx::query("update issue_events set body = 'tampered' where id = $1")
        .bind(comment.id)
        .execute(&mut conn)
        .await
        .expect_err("update rejected");
    assert_sqlstate(update, "23001", None);

    let delete = sqlx::query("delete from issue_events")
        .execute(&mut conn)
        .await
        .expect_err("delete rejected");
    assert_sqlstate(delete, "23001", None);

    let stored = store.events().list(issue.id).await.expect("list events");
    let stored = stored
        .into_iter()
        .find(|event| event.id == comment.id)
        .expect("comment survived");
    assert_eq!(stored.body.as_deref(), Some("original"));
    let events_before = count(&mut conn, "issue_events").await;
    assert!(events_before >= 2);

    // The sanctioned path, a human deleting the whole project, still works.
    delete_project(
        &ports,
        DeleteProjectInput {
            key: "TAC".to_owned(),
            confirm_key: "TAC".to_owned(),
            actor: Some("human".to_owned()),
            agent: None,
        },
    )
    .await
    .expect("delete project");
    assert!(
        store
            .projects()
            .find_by_key("TAC")
            .await
            .expect("project")
            .is_none()
    );
    assert_eq!(count(&mut conn, "issues").await, 0);
    assert_eq!(count(&mut conn, "issue_events").await, 0);

    let missing = delete_project(
        &ports,
        DeleteProjectInput {
            key: "TAC".to_owned(),
            confirm_key: "TAC".to_owned(),
            actor: Some("human".to_owned()),
            agent: None,
        },
    )
    .await
    .expect_err("deleted project");
    let missing = service_error(&missing).expect("service error");
    assert_eq!(missing.code, ErrorCode::NotFound);

    drop(conn);
    fixture.close().await;
}

#[tokio::test]
async fn raw_sql_claim_fence_is_one_active_claim_per_project() {
    let fixture = Fixture::new("claim_fence").await;
    let store = fixture.store();
    let ports = fixture.ports();
    seed_project(&store, "TAC").await;
    seed_project(&store, "OPS").await;
    create_agent(&store, "alpha").await.expect("agent");

    let held = create_issue(&ports, issue_input("TAC", "Held", "todo", false))
        .await
        .expect("held issue");
    let operations = create_issue(&ports, issue_input("OPS", "Operations", "todo", false))
        .await
        .expect("operations issue");
    let claimed = claim_next(
        &ports,
        &ClaimNextOptions {
            project: Some("TAC".to_owned()),
        },
        "alpha",
    )
    .await
    .expect("claim");
    assert_eq!(claimed.key, held.key);
    assert_eq!(claimed.status, Status::InProgress);
    assert_eq!(claimed.claimed_by.as_deref(), Some("alpha"));

    let second = create_issue(&ports, issue_input("TAC", "Second", "todo", false))
        .await
        .expect("second issue");

    let mut conn = fixture.db.connect().await.expect("connect");
    sqlx::query("update issues set status = 'in_progress', claimed_by = $1 where key = $2")
        .bind("alpha")
        .bind(&operations.key)
        .execute(&mut conn)
        .await
        .expect("another project is allowed");

    let conflict =
        sqlx::query("update issues set status = 'in_progress', claimed_by = $1 where key = $2")
            .bind("alpha")
            .bind(&second.key)
            .execute(&mut conn)
            .await
            .expect_err("second claim in the same project");
    assert_sqlstate(
        conflict,
        "23505",
        Some("issues_one_active_claim_per_agent_project"),
    );

    let unchanged: (String, Option<String>) =
        sqlx::query_as("select status, claimed_by from issues where key = $1")
            .bind(&second.key)
            .fetch_one(&mut conn)
            .await
            .expect("second row");
    assert_eq!(unchanged.0, "todo");
    assert_eq!(unchanged.1, None);

    let active: i64 = sqlx::query_scalar(
        "select count(*) from issues
         where claimed_by = 'alpha' and status in ('in_progress', 'in_review')",
    )
    .fetch_one(&mut conn)
    .await
    .expect("active claims");
    assert_eq!(active, 2);

    drop(conn);
    fixture.close().await;
}

#[tokio::test]
async fn raw_sql_check_and_foreign_key_violations() {
    let fixture = Fixture::new("constraints").await;
    let store = fixture.store();
    let ports = fixture.ports();
    seed_project(&store, "TAC").await;
    let issue = create_issue(
        &ports,
        issue_input("TAC", "Constraint target", "todo", false),
    )
    .await
    .expect("create issue");
    let mut conn = fixture.db.connect().await.expect("connect");

    let status = sqlx::query("update issues set status = 'blocked' where id = $1")
        .bind(issue.id)
        .execute(&mut conn)
        .await
        .expect_err("invalid status");
    assert_sqlstate(status, "23514", Some("issues_status_valid"));

    let priority = sqlx::query("update issues set priority = 9 where id = $1")
        .bind(issue.id)
        .execute(&mut conn)
        .await
        .expect_err("invalid priority");
    assert_sqlstate(priority, "23514", Some("issues_priority_valid"));

    let kind = sqlx::query(
        "insert into issue_events (issue_id, kind, actor_type) values ($1, 'nope', 'human')",
    )
    .bind(issue.id)
    .execute(&mut conn)
    .await
    .expect_err("invalid event kind");
    assert_sqlstate(kind, "23514", Some("issue_events_kind_valid"));

    let claimed_by = sqlx::query("update issues set claimed_by = 'ghost' where id = $1")
        .bind(issue.id)
        .execute(&mut conn)
        .await
        .expect_err("unknown agent");
    assert_sqlstate(claimed_by, "23503", Some("issues_claimed_by_fkey"));

    let event_fk = sqlx::query(
        "insert into issue_events (issue_id, kind, actor_type) values (999999, 'comment', 'human')",
    )
    .execute(&mut conn)
    .await
    .expect_err("unknown issue");
    assert_sqlstate(event_fk, "23503", None);

    let project_fk = sqlx::query(
        "insert into issues (project_id, number, key, title) values (999999, 99, 'ZZZ-99', 'x')",
    )
    .execute(&mut conn)
    .await
    .expect_err("unknown project");
    assert_sqlstate(project_fk, "23503", None);

    drop(conn);
    fixture.close().await;
}

#[tokio::test]
async fn event_hub_delivers_project_changes_and_closes_idempotently() {
    let fixture = Fixture::new("event_hub").await;
    let ports = fixture.ports();
    let hub = PgEventHub::new(fixture.db.url().to_owned());

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<i32>();
    let unsubscribe = hub
        .subscribe(Box::new(move |project_id| {
            let _ = tx.send(project_id);
        }))
        .await
        .expect("subscribe");
    let stats = hub.stats();
    assert_eq!(stats.subscribers, 1);
    assert_eq!(stats.clients, 1);

    let store = fixture.store();
    let project = create_project(
        &store,
        CreateProjectInput {
            key: "TAC".to_owned(),
            name: "Tactics".to_owned(),
            ..Default::default()
        },
    )
    .await
    .expect("create project");
    create_issue(&ports, issue_input("TAC", "Notify", "backlog", false))
        .await
        .expect("create issue");

    let received = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("notification within five seconds")
        .expect("channel open");
    assert_eq!(received, project.id);

    unsubscribe();
    let stats = hub.stats();
    assert_eq!(stats.subscribers, 0);
    assert_eq!(stats.clients, 1);

    hub.close().await;
    hub.close().await;
    let stats = hub.stats();
    assert_eq!(stats.subscribers, 0);
    assert_eq!(stats.clients, 0);

    let closed = match hub.subscribe(Box::new(|_| {})).await {
        Ok(_) => panic!("closed hub accepted a subscriber"),
        Err(error) => error,
    };
    assert!(matches!(closed, PortError::Backend(_)));
    assert!(closed.to_string().contains("event hub is closed"));

    fixture.close().await;
}
