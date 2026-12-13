//! Use-case parity tests for projects, features, and agent identity against the
//! local Postgres on 55432.
//!
//! Every test creates and drops its own `curved_test_projects_*` database and
//! drives the real repositories through [`PgPorts`]; no mock stands in for a
//! constraint, trigger, or lock. Assertions mirror `test/projects.test.ts`,
//! `test/feature-use-cases.test.ts`, and the identity section of
//! `test/agents.test.ts`.

use std::sync::Arc;

use curved_application::AppError;
use curved_application::ports::{Ports, TokenCodec, WebAuthnEngine};
use curved_application::use_cases::{agents, features, issues, labels, projects, relations};
use curved_crypto::Sha256TokenCodec;
use curved_domain::{
    ByStatus, ErrorCode, FeatureStatus, ProjectProgress, ProjectStatus, empty_progress,
};
use curved_postgres::bind::PgPorts;
use curved_postgres::db::connect_lazy;
use curved_testing::TestDb;
use curved_testing::support::{FakeWebAuthn, service_error};
use sqlx::PgPool;

/// Ports over the throwaway database with the real token codec and the fake
/// WebAuthn engine: no test here exercises a browser ceremony.
fn ports_for(db: &TestDb) -> PgPorts {
    let tokens: Arc<dyn TokenCodec> = Arc::new(Sha256TokenCodec::new());
    let webauthn: Arc<dyn WebAuthnEngine> = Arc::new(FakeWebAuthn::new());
    PgPorts::new(
        connect_lazy(db.url()).expect("lazy test pool"),
        tokens,
        None,
        webauthn,
    )
}

/// Asserts the error is a service failure with `code`.
fn assert_code<T>(result: Result<T, AppError>, code: ErrorCode) {
    match result {
        Ok(_) => panic!("expected {code} error but the call succeeded"),
        Err(error) => {
            let service = service_error(&error)
                .unwrap_or_else(|| panic!("expected {code} service error, got {error}"));
            assert_eq!(
                service.code, code,
                "unexpected message: {}",
                service.message
            );
        }
    }
}

/// Asserts the error is a service failure with exactly `code` and `message`.
fn assert_message<T>(result: Result<T, AppError>, code: ErrorCode, message: &str) {
    match result {
        Ok(_) => panic!("expected {code} error but the call succeeded"),
        Err(error) => {
            let service = service_error(&error)
                .unwrap_or_else(|| panic!("expected {code} service error, got {error}"));
            assert_eq!(service.code, code, "unexpected code for {message:?}");
            assert_eq!(service.message, message);
        }
    }
}

/// The domain renders timestamps as JS `toISOString()`: 24 characters,
/// `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn assert_iso_millis(value: &str) {
    assert_eq!(value.len(), 24, "timestamp {value:?}");
    assert_eq!(&value[10..11], "T", "timestamp {value:?}");
    assert_eq!(&value[19..20], ".", "timestamp {value:?}");
    assert!(value.ends_with('Z'), "timestamp {value:?}");
}

fn project_input(key: &str, name: &str) -> projects::CreateProjectInput {
    projects::CreateProjectInput {
        key: key.to_owned(),
        name: name.to_owned(),
        ..Default::default()
    }
}

fn update_input(key: &str) -> projects::UpdateProjectInput {
    projects::UpdateProjectInput {
        key: key.to_owned(),
        ..Default::default()
    }
}

fn issue_input(project: &str, title: &str) -> issues::CreateIssueInput {
    issues::CreateIssueInput {
        project: project.to_owned(),
        title: title.to_owned(),
        description: None,
        priority: None,
        status: None,
        parent: None,
        spec: false,
        feature: None,
        actor: None,
    }
}

fn move_input(key: &str, to: &str) -> issues::MoveIssueInput {
    issues::MoveIssueInput {
        key: key.to_owned(),
        to: to.to_owned(),
        actor: Some("human".to_owned()),
        agent: None,
        body: None,
    }
}

fn feature_input(project: &str, title: &str) -> features::CreateFeatureInput {
    features::CreateFeatureInput {
        project: project.to_owned(),
        title: title.to_owned(),
        ..Default::default()
    }
}

fn move_feature_input(project: &str, number: i32, status: &str) -> features::MoveFeatureInput {
    features::MoveFeatureInput {
        project: project.to_owned(),
        number,
        status: status.to_owned(),
        ..Default::default()
    }
}

/// Seeds a `TAC` project through the real use case.
async fn seed_project(ports: &PgPorts, key: &str) {
    let store = ports.reader();
    projects::create_project(&*store, project_input(key, "Tactics"))
        .await
        .expect("seed project");
}

async fn count_with_i32(pool: &PgPool, sql: &str, value: i32) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .bind(value)
        .fetch_one(pool)
        .await
        .expect("count query")
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_project_returns_new_project_with_next_number_and_iso_timestamp() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    let project = projects::create_project(&*store, project_input("TAC", "Tactics"))
        .await
        .expect("create project");

    assert_eq!(project.key, "TAC");
    assert_eq!(project.name, "Tactics");
    assert_eq!(project.next_number, 1);
    assert_iso_millis(&project.created_at);

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn list_projects_returns_projects_ordered_by_key() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(&*store, project_input("ZZZ", "Last"))
        .await
        .expect("create ZZZ");
    projects::create_project(&*store, project_input("AAA", "First"))
        .await
        .expect("create AAA");
    projects::create_project(&*store, project_input("MMM", "Middle"))
        .await
        .expect("create MMM");

    let listed = projects::list_projects(&*store, None)
        .await
        .expect("list projects");

    assert_eq!(
        listed
            .iter()
            .map(|project| project.key.as_str())
            .collect::<Vec<_>>(),
        ["AAA", "MMM", "ZZZ"]
    );
    assert_eq!(
        listed
            .iter()
            .map(|project| project.name.as_str())
            .collect::<Vec<_>>(),
        ["First", "Middle", "Last"]
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_project_rejects_duplicate_key_with_duplicate_error() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(&*store, project_input("DUP", "Original"))
        .await
        .expect("create original");

    assert_message(
        projects::create_project(&*store, project_input("DUP", "Copy")).await,
        ErrorCode::Duplicate,
        "project key \"DUP\" already exists",
    );

    let listed = projects::list_projects(&*store, None)
        .await
        .expect("list projects");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Original");

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_project_rejects_invalid_key_with_validation_error() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    for key in ["tac", "TAC-1", "", "A B"] {
        let expected = format!("project key \"{key}\" must match ^[A-Z][A-Z0-9]{{1,9}}$");
        assert_message(
            projects::create_project(&*store, project_input(key, "Invalid")).await,
            ErrorCode::Validation,
            &expected,
        );
    }

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_project_rejects_blank_name_with_validation_error() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    for name in ["", "   "] {
        assert_message(
            projects::create_project(&*store, project_input("BLK", name)).await,
            ErrorCode::Validation,
            "project name must not be empty",
        );
    }

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_project_defaults_status_planned_empty_fields_and_empty_progress() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    let project = projects::create_project(&*store, project_input("DEF", "Defaults"))
        .await
        .expect("create project");

    assert_eq!(project.status, ProjectStatus::Planned);
    assert_eq!(project.summary, "");
    assert_eq!(project.description, "");
    assert!(project.priority.is_none());
    assert!(project.start_date.is_none());
    assert!(project.target_date.is_none());
    assert!(project.archived_at.is_none());
    assert_eq!(project.progress, empty_progress());
    assert_iso_millis(&project.created_at);
    assert_iso_millis(&project.updated_at);

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_project_persists_every_supplied_field() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(
        &*store,
        projects::CreateProjectInput {
            key: "FULL".to_owned(),
            name: "Full project".to_owned(),
            summary: Some("  Ship the tactics rewrite  ".to_owned()),
            description: Some("First line.\nSecond line.".to_owned()),
            status: Some("paused".to_owned()),
            priority: Some(2),
            start_date: Some("2026-01-15".to_owned()),
            target_date: Some("2026-03-01".to_owned()),
        },
    )
    .await
    .expect("create project");

    let project = projects::get_project(&*store, "FULL")
        .await
        .expect("get project");

    assert_eq!(project.name, "Full project");
    assert_eq!(project.summary, "Ship the tactics rewrite");
    assert_eq!(project.description, "First line.\nSecond line.");
    assert_eq!(project.status, ProjectStatus::Paused);
    assert_eq!(project.priority.map(|priority| priority.get()), Some(2));
    assert_eq!(project.start_date.as_deref(), Some("2026-01-15"));
    assert_eq!(project.target_date.as_deref(), Some("2026-03-01"));
    assert!(project.archived_at.is_none());
    assert_eq!(project.progress, empty_progress());

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn list_projects_excludes_archived_unless_include_archived() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(&*store, project_input("ZZZ", "Last"))
        .await
        .expect("create ZZZ");
    projects::create_project(&*store, project_input("AAA", "First"))
        .await
        .expect("create AAA");
    projects::create_project(&*store, project_input("MMM", "Middle"))
        .await
        .expect("create MMM");

    let mut archive = update_input("MMM");
    archive.archived = Some(true);
    let archived = projects::update_project(&ports, archive)
        .await
        .expect("archive project");
    let archived_at = archived.archived_at.expect("archivedAt");
    assert_iso_millis(&archived_at);

    let active = projects::list_projects(&*store, None)
        .await
        .expect("list active");
    assert_eq!(
        active
            .iter()
            .map(|project| project.key.as_str())
            .collect::<Vec<_>>(),
        ["AAA", "ZZZ"]
    );

    let all = projects::list_projects(
        &*store,
        Some(projects::ListProjectsOptions {
            include_archived: true,
        }),
    )
    .await
    .expect("list all");
    assert_eq!(
        all.iter()
            .map(|project| project.key.as_str())
            .collect::<Vec<_>>(),
        ["AAA", "MMM", "ZZZ"]
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn update_project_changes_only_the_supplied_fields() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(
        &*store,
        projects::CreateProjectInput {
            key: "TAC".to_owned(),
            name: "Tactics".to_owned(),
            summary: Some("Original summary".to_owned()),
            description: Some("Original description".to_owned()),
            status: Some("planned".to_owned()),
            priority: Some(2),
            start_date: Some("2026-01-01".to_owned()),
            target_date: Some("2026-02-01".to_owned()),
        },
    )
    .await
    .expect("create project");

    let mut patch = update_input("TAC");
    patch.name = Some("Tactics v2".to_owned());
    let updated = projects::update_project(&ports, patch)
        .await
        .expect("update project");

    assert_eq!(updated.name, "Tactics v2");
    assert_eq!(updated.summary, "Original summary");
    assert_eq!(updated.description, "Original description");
    assert_eq!(updated.status, ProjectStatus::Planned);
    assert_eq!(updated.priority.map(|priority| priority.get()), Some(2));
    assert_eq!(updated.start_date.as_deref(), Some("2026-01-01"));
    assert_eq!(updated.target_date.as_deref(), Some("2026-02-01"));
    assert!(updated.archived_at.is_none());

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn update_project_clears_priority_and_dates_when_passed_null() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(
        &*store,
        projects::CreateProjectInput {
            key: "TAC".to_owned(),
            name: "Tactics".to_owned(),
            priority: Some(1),
            start_date: Some("2026-01-01".to_owned()),
            target_date: Some("2026-02-01".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("create project");

    let mut patch = update_input("TAC");
    patch.priority = Some(None);
    patch.start_date = Some(None);
    patch.target_date = Some(None);
    let cleared = projects::update_project(&ports, patch)
        .await
        .expect("clear fields");

    assert!(cleared.priority.is_none());
    assert!(cleared.start_date.is_none());
    assert!(cleared.target_date.is_none());
    assert_eq!(cleared.name, "Tactics");

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn update_project_archives_and_restores_a_project() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(&*store, project_input("ARC", "Archivable"))
        .await
        .expect("create project");

    let mut archive = update_input("ARC");
    archive.archived = Some(true);
    let archived = projects::update_project(&ports, archive)
        .await
        .expect("archive project");
    assert!(archived.archived_at.is_some());
    assert_eq!(
        projects::list_projects(&*store, None)
            .await
            .expect("list active"),
        Vec::new()
    );
    assert_eq!(
        projects::list_projects(
            &*store,
            Some(projects::ListProjectsOptions {
                include_archived: true,
            }),
        )
        .await
        .expect("list all")
        .iter()
        .map(|project| project.key.as_str())
        .collect::<Vec<_>>(),
        ["ARC"]
    );

    let mut restore = update_input("ARC");
    restore.archived = Some(false);
    let restored = projects::update_project(&ports, restore)
        .await
        .expect("restore project");
    assert!(restored.archived_at.is_none());
    assert_eq!(
        projects::list_projects(&*store, None)
            .await
            .expect("list active")
            .iter()
            .map(|project| project.key.as_str())
            .collect::<Vec<_>>(),
        ["ARC"]
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn update_project_rejects_unknown_key_with_not_found() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    let mut patch = update_input("NOPE");
    patch.name = Some("Ghost".to_owned());
    assert_message(
        projects::update_project(&ports, patch).await,
        ErrorCode::NotFound,
        "project \"NOPE\" not found",
    );

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn update_project_rejects_an_empty_update_with_validation() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(&*store, project_input("TAC", "Tactics"))
        .await
        .expect("create project");

    assert_message(
        projects::update_project(&ports, update_input("TAC")).await,
        ErrorCode::Validation,
        "at least one project field is required",
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn update_project_validates_status_priority_dates_summary_and_description() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(&*store, project_input("TAC", "Tactics"))
        .await
        .expect("create project");

    let mut bad_status = update_input("TAC");
    bad_status.status = Some("started".to_owned());
    assert_code(
        projects::update_project(&ports, bad_status).await,
        ErrorCode::Validation,
    );

    let mut bad_priority = update_input("TAC");
    bad_priority.priority = Some(Some(5));
    assert_code(
        projects::update_project(&ports, bad_priority).await,
        ErrorCode::Validation,
    );

    let mut bad_date = update_input("TAC");
    bad_date.start_date = Some(Some("2026-02-31".to_owned()));
    assert_code(
        projects::update_project(&ports, bad_date).await,
        ErrorCode::Validation,
    );

    let mut bad_summary = update_input("TAC");
    bad_summary.summary = Some("x".repeat(256));
    assert_code(
        projects::update_project(&ports, bad_summary).await,
        ErrorCode::Validation,
    );

    let mut bad_description = update_input("TAC");
    bad_description.description = Some("x".repeat(20_001));
    assert_code(
        projects::update_project(&ports, bad_description).await,
        ErrorCode::Validation,
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn update_project_forbids_non_human_actors() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    projects::create_project(&*store, project_input("TAC", "Tactics"))
        .await
        .expect("create project");

    let mut patch = update_input("TAC");
    patch.name = Some("Agent edit".to_owned());
    patch.actor = Some("agent".to_owned());
    patch.agent = Some("bot".to_owned());
    assert_message(
        projects::update_project(&ports, patch).await,
        ErrorCode::ForbiddenTransition,
        "actor \"agent\" may not edit project \"TAC\"",
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn delete_project_removes_issues_events_labels_and_relations() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();
    let pool = db.pool().expect("test pool");

    seed_project(&ports, "TAC").await;
    projects::create_project(&*store, project_input("OPS", "Operations"))
        .await
        .expect("create OPS");

    let tactics = issues::create_issue(&ports, issue_input("TAC", "Tactics task"))
        .await
        .expect("create tactics issue");
    let mut child_input = issue_input("TAC", "Tactics child");
    child_input.parent = Some(tactics.key.clone());
    let child = issues::create_issue(&ports, child_input)
        .await
        .expect("create child issue");
    let operations = issues::create_issue(&ports, issue_input("OPS", "Ops task"))
        .await
        .expect("create ops issue");

    labels::set_issue_labels(
        &ports,
        labels::SetIssueLabelsInput {
            key: tactics.key.clone(),
            labels: vec!["queue".to_owned(), "urgent".to_owned()],
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("set labels");
    relations::add_relation(
        &ports,
        relations::AddRelationInput {
            blocked: operations.key.clone(),
            blocking: child.key.clone(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("add relation");

    let tactics_project_id = tactics.project_id;
    assert_eq!(
        count_with_i32(
            &pool,
            "select count(*) from issues where project_id = $1",
            tactics_project_id,
        )
        .await,
        2
    );
    assert_eq!(
        count_with_i32(
            &pool,
            "select count(*) from labels where project_id = $1",
            tactics_project_id,
        )
        .await,
        2
    );

    let deleted = projects::delete_project(
        &ports,
        projects::DeleteProjectInput {
            key: "TAC".to_owned(),
            confirm_key: "TAC".to_owned(),
            ..Default::default()
        },
    )
    .await
    .expect("delete project");
    assert_eq!(deleted.key, "TAC");

    assert_eq!(
        projects::list_projects(
            &*store,
            Some(projects::ListProjectsOptions {
                include_archived: true,
            }),
        )
        .await
        .expect("list all")
        .iter()
        .map(|project| project.key.as_str())
        .collect::<Vec<_>>(),
        ["OPS"]
    );
    assert_message(
        projects::get_project(&*store, "TAC").await,
        ErrorCode::NotFound,
        "project \"TAC\" not found",
    );

    let remaining: Vec<String> = sqlx::query_scalar("select key from issues order by key")
        .fetch_all(&pool)
        .await
        .expect("remaining issues");
    assert_eq!(remaining, vec![operations.key.clone()]);

    assert_eq!(
        count_with_i32(
            &pool,
            "select count(*) from issue_events where issue_id = $1",
            tactics.id,
        )
        .await,
        0
    );
    assert_eq!(
        count_with_i32(
            &pool,
            "select count(*) from issue_events where issue_id = $1",
            child.id,
        )
        .await,
        0
    );
    assert_eq!(
        count_with_i32(
            &pool,
            "select count(*) from issue_labels where issue_id = $1",
            tactics.id,
        )
        .await,
        0
    );
    assert_eq!(
        count_with_i32(
            &pool,
            "select count(*) from labels where project_id = $1",
            tactics.project_id,
        )
        .await,
        0
    );
    assert_eq!(
        count_with_i32(
            &pool,
            "select count(*) from issue_relations where blocked_issue_id = $1",
            operations.id,
        )
        .await,
        0
    );
    assert!(
        count_with_i32(
            &pool,
            "select count(*) from issue_events where issue_id = $1",
            operations.id,
        )
        .await
            >= 1
    );

    drop(pool);
    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn delete_project_leaves_key_reusable_with_numbering_from_one() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;
    issues::create_issue(&ports, issue_input("TAC", "Old task"))
        .await
        .expect("create issue");

    projects::delete_project(
        &ports,
        projects::DeleteProjectInput {
            key: "TAC".to_owned(),
            confirm_key: "TAC".to_owned(),
            ..Default::default()
        },
    )
    .await
    .expect("delete project");

    projects::create_project(&*store, project_input("TAC", "Tactics again"))
        .await
        .expect("recreate project");
    let recreated = issues::create_issue(&ports, issue_input("TAC", "New task"))
        .await
        .expect("create issue");

    assert_eq!(recreated.key, "TAC-1");

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn delete_project_requires_the_key_as_confirm_key() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;

    assert_message(
        projects::delete_project(
            &ports,
            projects::DeleteProjectInput {
                key: "TAC".to_owned(),
                confirm_key: "OPS".to_owned(),
                ..Default::default()
            },
        )
        .await,
        ErrorCode::Validation,
        "deleting project \"TAC\" requires the same key as confirmKey",
    );
    assert_eq!(
        projects::get_project(&*store, "TAC")
            .await
            .expect("project survives")
            .key,
        "TAC"
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn delete_project_rejects_unknown_key_with_not_found() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    assert_message(
        projects::delete_project(
            &ports,
            projects::DeleteProjectInput {
                key: "NOPE".to_owned(),
                confirm_key: "NOPE".to_owned(),
                ..Default::default()
            },
        )
        .await,
        ErrorCode::NotFound,
        "project \"NOPE\" not found",
    );

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn delete_project_second_time_is_not_found() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    seed_project(&ports, "TAC").await;
    projects::delete_project(
        &ports,
        projects::DeleteProjectInput {
            key: "TAC".to_owned(),
            confirm_key: "TAC".to_owned(),
            ..Default::default()
        },
    )
    .await
    .expect("first delete");

    assert_message(
        projects::delete_project(
            &ports,
            projects::DeleteProjectInput {
                key: "TAC".to_owned(),
                confirm_key: "TAC".to_owned(),
                ..Default::default()
            },
        )
        .await,
        ErrorCode::NotFound,
        "project \"TAC\" not found",
    );

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn delete_project_forbids_non_human_actors() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;

    assert_message(
        projects::delete_project(
            &ports,
            projects::DeleteProjectInput {
                key: "TAC".to_owned(),
                confirm_key: "TAC".to_owned(),
                actor: Some("agent".to_owned()),
                agent: Some("bot".to_owned()),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
        "actor \"agent\" may not delete project \"TAC\"",
    );
    assert_eq!(
        projects::get_project(&*store, "TAC")
            .await
            .expect("project survives")
            .key,
        "TAC"
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn get_project_rejects_unknown_key_with_not_found() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    assert_message(
        projects::get_project(&*store, "NOPE").await,
        ErrorCode::NotFound,
        "project \"NOPE\" not found",
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn get_project_reports_progress_across_issue_statuses() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;

    issues::create_issue(&ports, issue_input("TAC", "Backlog"))
        .await
        .expect("backlog issue");

    let mut todo = issue_input("TAC", "Todo");
    todo.status = Some("todo".to_owned());
    issues::create_issue(&ports, todo)
        .await
        .expect("todo issue");

    let mut spec = issue_input("TAC", "Spec plan");
    spec.spec = true;
    issues::create_issue(&ports, spec)
        .await
        .expect("spec issue");

    let mut in_progress = issue_input("TAC", "In progress");
    in_progress.status = Some("todo".to_owned());
    let in_progress = issues::create_issue(&ports, in_progress)
        .await
        .expect("in progress issue");
    issues::move_issue(&ports, move_input(&in_progress.key, "in_progress"))
        .await
        .expect("start issue");

    let mut in_review = issue_input("TAC", "In review");
    in_review.status = Some("todo".to_owned());
    let in_review = issues::create_issue(&ports, in_review)
        .await
        .expect("in review issue");
    issues::move_issue(&ports, move_input(&in_review.key, "in_progress"))
        .await
        .expect("start review issue");
    issues::move_issue(&ports, move_input(&in_review.key, "in_review"))
        .await
        .expect("review issue");

    for title in ["Done one", "Done two"] {
        let mut done = issue_input("TAC", title);
        done.status = Some("todo".to_owned());
        let done = issues::create_issue(&ports, done)
            .await
            .expect("done issue");
        issues::move_issue(&ports, move_input(&done.key, "in_progress"))
            .await
            .expect("start done issue");
        issues::move_issue(&ports, move_input(&done.key, "in_review"))
            .await
            .expect("review done issue");
        issues::move_issue(&ports, move_input(&done.key, "done"))
            .await
            .expect("finish done issue");
    }

    let project = projects::get_project(&*store, "TAC")
        .await
        .expect("get project");

    assert_eq!(
        project.progress,
        ProjectProgress {
            total: 6,
            done: 2,
            by_status: ByStatus {
                backlog: 1,
                todo: 1,
                in_progress: 1,
                in_review: 1,
                done: 2,
            },
        }
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

// ---------------------------------------------------------------------------
// Features
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_feature_by_human_starts_numbered_list_at_f1_planned() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    seed_project(&ports, "TAC").await;

    let feature = features::create_feature(&ports, feature_input("TAC", "  Dark mode  "))
        .await
        .expect("create feature");

    assert_eq!(feature.project_key, "TAC");
    assert_eq!(feature.number, 1);
    assert_eq!(feature.title, "Dark mode");
    assert_eq!(feature.description, "");
    assert_eq!(feature.status, FeatureStatus::Planned);
    assert_eq!(feature.allowed_transitions, vec![FeatureStatus::InProgress]);
    assert_iso_millis(&feature.created_at);
    assert_iso_millis(&feature.updated_at);

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_feature_by_agent_appends_next_number_and_keeps_description() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;
    features::create_feature(&ports, feature_input("TAC", "First"))
        .await
        .expect("first feature");
    agents::create_agent(&*store, "worker")
        .await
        .expect("create agent");

    let feature = features::create_feature(
        &ports,
        features::CreateFeatureInput {
            project: "TAC".to_owned(),
            title: "Second".to_owned(),
            description: Some("Plain text\nwith a line break".to_owned()),
            actor: Some("agent".to_owned()),
            agent: Some("worker".to_owned()),
        },
    )
    .await
    .expect("agent feature");

    assert_eq!(feature.number, 2);
    assert_eq!(feature.status, FeatureStatus::Planned);
    assert_eq!(feature.description, "Plain text\nwith a line break");
    assert_eq!(feature.allowed_transitions, vec![FeatureStatus::InProgress]);

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_feature_refuses_git_and_system_actors_without_writing() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;

    for actor in ["git", "system"] {
        let mut input = feature_input("TAC", "Not allowed");
        input.actor = Some(actor.to_owned());
        assert_message(
            features::create_feature(&ports, input).await,
            ErrorCode::ForbiddenTransition,
            &format!("actor \"{actor}\" may not create features in project \"TAC\""),
        );
    }

    let listed = features::list_features(
        &*store,
        features::ListFeaturesInput {
            project: "TAC".to_owned(),
            status: None,
        },
    )
    .await
    .expect("list features");
    assert!(listed.is_empty());

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_feature_reports_unknown_project_as_not_found() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    assert_message(
        features::create_feature(&ports, feature_input("NOPE", "Orphan")).await,
        ErrorCode::NotFound,
        "project \"NOPE\" not found",
    );

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn list_features_returns_number_order_filters_by_status_and_needs_no_actor() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;
    features::create_feature(&ports, feature_input("TAC", "Planned"))
        .await
        .expect("planned feature");
    features::create_feature(&ports, feature_input("TAC", "Moving"))
        .await
        .expect("moving feature");
    features::create_feature(&ports, feature_input("TAC", "Finished"))
        .await
        .expect("finished feature");

    features::move_feature(&ports, move_feature_input("TAC", 2, "in_progress"))
        .await
        .expect("start feature two");
    features::move_feature(&ports, move_feature_input("TAC", 3, "in_progress"))
        .await
        .expect("start feature three");
    features::move_feature(&ports, move_feature_input("TAC", 3, "done"))
        .await
        .expect("finish feature three");

    let all = features::list_features(
        &*store,
        features::ListFeaturesInput {
            project: "TAC".to_owned(),
            status: None,
        },
    )
    .await
    .expect("list all features");
    assert_eq!(
        all.iter().map(|feature| feature.number).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(
        all.iter().map(|feature| feature.status).collect::<Vec<_>>(),
        [
            FeatureStatus::Planned,
            FeatureStatus::InProgress,
            FeatureStatus::Done
        ]
    );

    let planned = features::list_features(
        &*store,
        features::ListFeaturesInput {
            project: "TAC".to_owned(),
            status: Some("planned".to_owned()),
        },
    )
    .await
    .expect("list planned");
    assert_eq!(
        planned
            .iter()
            .map(|feature| feature.number)
            .collect::<Vec<_>>(),
        [1]
    );

    let in_progress = features::list_features(
        &*store,
        features::ListFeaturesInput {
            project: "TAC".to_owned(),
            status: Some("in_progress".to_owned()),
        },
    )
    .await
    .expect("list in progress");
    assert_eq!(
        in_progress
            .iter()
            .map(|feature| feature.number)
            .collect::<Vec<_>>(),
        [2]
    );

    let done = features::list_features(
        &*store,
        features::ListFeaturesInput {
            project: "TAC".to_owned(),
            status: Some("done".to_owned()),
        },
    )
    .await
    .expect("list done");
    assert_eq!(
        done.iter()
            .map(|feature| feature.number)
            .collect::<Vec<_>>(),
        [3]
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn list_features_reports_unknown_project_as_not_found() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    assert_message(
        features::list_features(
            &*store,
            features::ListFeaturesInput {
                project: "NOPE".to_owned(),
                status: None,
            },
        )
        .await,
        ErrorCode::NotFound,
        "project \"NOPE\" not found",
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn move_feature_takes_every_legal_edge_and_returns_successors() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    seed_project(&ports, "TAC").await;
    features::create_feature(&ports, feature_input("TAC", "Journey"))
        .await
        .expect("create feature");

    let started = features::move_feature(&ports, move_feature_input("TAC", 1, "in_progress"))
        .await
        .expect("start feature");
    assert_eq!(started.status, FeatureStatus::InProgress);
    assert_eq!(
        started.allowed_transitions,
        vec![FeatureStatus::Planned, FeatureStatus::Done]
    );

    let reopened = features::move_feature(&ports, move_feature_input("TAC", 1, "planned"))
        .await
        .expect("reopen feature");
    assert_eq!(reopened.status, FeatureStatus::Planned);
    assert_eq!(
        reopened.allowed_transitions,
        vec![FeatureStatus::InProgress]
    );

    features::move_feature(&ports, move_feature_input("TAC", 1, "in_progress"))
        .await
        .expect("restart feature");
    let finished = features::move_feature(&ports, move_feature_input("TAC", 1, "done"))
        .await
        .expect("finish feature");
    assert_eq!(finished.status, FeatureStatus::Done);
    assert_eq!(
        finished.allowed_transitions,
        vec![FeatureStatus::InProgress]
    );

    let restarted = features::move_feature(&ports, move_feature_input("TAC", 1, "in_progress"))
        .await
        .expect("restart finished feature");
    assert_eq!(restarted.status, FeatureStatus::InProgress);
    assert_eq!(
        restarted.allowed_transitions,
        vec![FeatureStatus::Planned, FeatureStatus::Done]
    );

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn move_feature_rejects_planned_to_done_and_done_to_planned() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    seed_project(&ports, "TAC").await;
    features::create_feature(&ports, feature_input("TAC", "Guard"))
        .await
        .expect("create feature");

    assert_message(
        features::move_feature(&ports, move_feature_input("TAC", 1, "done")).await,
        ErrorCode::IllegalTransition,
        "feature F1 cannot move from \"planned\" to \"done\"",
    );

    features::move_feature(&ports, move_feature_input("TAC", 1, "in_progress"))
        .await
        .expect("start feature");
    features::move_feature(&ports, move_feature_input("TAC", 1, "done"))
        .await
        .expect("finish feature");

    assert_message(
        features::move_feature(&ports, move_feature_input("TAC", 1, "planned")).await,
        ErrorCode::IllegalTransition,
        "feature F1 cannot move from \"done\" to \"planned\"",
    );

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn move_feature_is_human_only_and_names_the_refused_actor() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;
    features::create_feature(&ports, feature_input("TAC", "Human move"))
        .await
        .expect("create feature");

    for actor in ["agent", "git", "system"] {
        let mut input = move_feature_input("TAC", 1, "in_progress");
        input.actor = Some(actor.to_owned());
        if actor == "agent" {
            input.agent = Some("worker".to_owned());
        }
        assert_message(
            features::move_feature(&ports, input).await,
            ErrorCode::ForbiddenTransition,
            &format!("actor \"{actor}\" may not move features"),
        );
    }

    let listed = features::list_features(
        &*store,
        features::ListFeaturesInput {
            project: "TAC".to_owned(),
            status: None,
        },
    )
    .await
    .expect("list features");
    assert_eq!(listed[0].status, FeatureStatus::Planned);

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn move_feature_reports_unknown_project_or_number_as_not_found() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);

    seed_project(&ports, "TAC").await;
    features::create_feature(&ports, feature_input("TAC", "Only one"))
        .await
        .expect("create feature");

    assert_message(
        features::move_feature(&ports, move_feature_input("NOPE", 1, "in_progress")).await,
        ErrorCode::NotFound,
        "feature F1 not found in project \"NOPE\"",
    );
    assert_message(
        features::move_feature(&ports, move_feature_input("TAC", 99, "in_progress")).await,
        ErrorCode::NotFound,
        "feature F99 not found in project \"TAC\"",
    );

    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn feature_titles_statuses_and_numbers_are_validated() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    seed_project(&ports, "TAC").await;
    features::create_feature(&ports, feature_input("TAC", "Valid"))
        .await
        .expect("create feature");

    assert_message(
        features::create_feature(&ports, feature_input("TAC", "   ")).await,
        ErrorCode::Validation,
        "feature title must not be empty",
    );
    assert_code(
        features::create_feature(&ports, feature_input("TAC", &"x".repeat(201))).await,
        ErrorCode::Validation,
    );
    assert_code(
        features::list_features(
            &*store,
            features::ListFeaturesInput {
                project: "TAC".to_owned(),
                status: Some("archived".to_owned()),
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        features::move_feature(&ports, move_feature_input("TAC", 1, "archived")).await,
        ErrorCode::Validation,
    );

    for number in [0, -1] {
        assert_code(
            features::move_feature(&ports, move_feature_input("TAC", number, "in_progress")).await,
            ErrorCode::Validation,
        );
    }

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

// ---------------------------------------------------------------------------
// Agents
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_agent_mints_prefixed_token_stores_only_its_hash_and_authenticates() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();
    let pool = db.pool().expect("test pool");

    let created = agents::create_agent(&*store, "  alpha  ")
        .await
        .expect("create agent");

    assert!(created.token.starts_with("crv_"));
    assert_eq!(created.token.len(), 36, "token {:?}", created.token);
    assert!(
        created.token[4..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "token {:?}",
        created.token
    );
    assert_eq!(created.agent.name, "alpha");

    let token_hash: String = sqlx::query_scalar("select token_hash from agents where name = $1")
        .bind("alpha")
        .fetch_one(&pool)
        .await
        .expect("agent row");
    assert_eq!(token_hash, Sha256TokenCodec::new().hash(&created.token));
    assert_eq!(token_hash.len(), 64);
    assert!(
        token_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    );
    assert_ne!(token_hash, created.token);

    let authenticated = agents::authenticate_agent(&*store, &created.token)
        .await
        .expect("authenticate");
    assert_eq!(authenticated.id, created.agent.id);
    assert_eq!(authenticated.name, "alpha");
    assert_eq!(authenticated.created_at, created.agent.created_at);

    drop(pool);
    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn create_agent_rejects_duplicate_names_and_invalid_names() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();
    let pool = db.pool().expect("test pool");

    agents::create_agent(&*store, "alpha")
        .await
        .expect("create alpha");

    assert_message(
        agents::create_agent(&*store, "alpha").await,
        ErrorCode::Duplicate,
        "agent \"alpha\" already exists",
    );
    assert_message(
        agents::create_agent(&*store, "  alpha  ").await,
        ErrorCode::Duplicate,
        "agent \"alpha\" already exists",
    );

    for name in ["", "   ", "\t\n"] {
        assert_message(
            agents::create_agent(&*store, name).await,
            ErrorCode::Validation,
            "agent name must not be empty",
        );
    }
    assert_message(
        agents::create_agent(&*store, &"x".repeat(101)).await,
        ErrorCode::Validation,
        "agent name must be at most 100 characters, got 101",
    );

    let count: i64 = sqlx::query_scalar("select count(*) from agents")
        .fetch_one(&pool)
        .await
        .expect("agent count");
    assert_eq!(count, 1);

    drop(pool);
    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn authenticate_agent_rejects_blank_and_unknown_tokens_and_ensure_agent_exists() {
    let db = TestDb::create("projects").await.expect("test database");
    let ports = ports_for(&db);
    let store = ports.reader();

    agents::create_agent(&*store, "alpha")
        .await
        .expect("create alpha");

    for token in ["", "   ", "\t\n"] {
        assert_message(
            agents::authenticate_agent(&*store, token).await,
            ErrorCode::NotAuthenticated,
            "agent token is not valid",
        );
    }
    assert_message(
        agents::authenticate_agent(&*store, &format!("crv_{}", "a".repeat(32))).await,
        ErrorCode::NotAuthenticated,
        "agent token is not valid",
    );

    agents::ensure_agent_exists(&*store, "alpha")
        .await
        .expect("alpha exists");
    assert_message(
        agents::ensure_agent_exists(&*store, "ghost").await,
        ErrorCode::NotFound,
        "agent \"ghost\" not found",
    );

    drop(store);
    drop(ports);
    db.drop().await.expect("drop test database");
}
