//! Use-case parity tests for issues, queue, blocking, comments, labels, and
//! relations against a real Postgres database.
//!
//! Each test creates its own `curved_test_*` database and drives the
//! application layer through [`PgPorts`]; every constraint, trigger, and lock
//! is the real one.

use std::sync::Arc;

use curved_application::AppResult;
use curved_application::ports::{Ports, UpdateIssueStatusInput};
use curved_application::use_cases::agents::create_agent;
use curved_application::use_cases::blocking::{
    BlockIssueInput, UnblockIssueInput, block_issue, unblock_issue,
};
use curved_application::use_cases::comments::{CommentInput, comment_on_issue};
use curved_application::use_cases::features::{CreateFeatureInput, create_feature};
use curved_application::use_cases::issues::{
    CreateIssueInput, ListIssuesOptions, MoveIssueInput, UpdateIssueInput, create_issue, get_issue,
    get_issue_timeline, list_issues, move_issue, update_issue,
};
use curved_application::use_cases::labels::{SetIssueLabelsInput, set_issue_labels};
use curved_application::use_cases::projects::{
    CreateProjectInput, DeleteProjectInput, UpdateProjectInput, create_project, delete_project,
    update_project,
};
use curved_application::use_cases::queue::{
    ClaimNextOptions, ReleaseClaimInput, SubmitForReviewInput, claim_next, release_claim,
    submit_for_review,
};
use curved_application::use_cases::relations::{
    AddRelationInput, RemoveRelationInput, add_relation, remove_relation,
};
use curved_crypto::Sha256TokenCodec;
use curved_domain::{
    ActorType, ErrorCode, EventKind, FeatureStatus, Issue, IssueFeature, IssueRef, Status,
};
use curved_postgres::bind::PgPorts;
use curved_testing::TestDb;
use curved_testing::support::{FakeWebAuthn, service_error};
use serde_json::{Value, json};
use sqlx::Connection;

/// One migrated throwaway database plus the ports bound to it.
struct Fixture {
    db: TestDb,
    ports: Arc<PgPorts>,
}

impl Fixture {
    async fn new(prefix: &str) -> Self {
        let db = TestDb::create(prefix).await.expect("create test database");
        let pool = db.pool().expect("build lazy pool");
        let ports = Arc::new(PgPorts::new(
            pool,
            Arc::new(Sha256TokenCodec::new()),
            None,
            Arc::new(FakeWebAuthn::default()),
        ));
        Self { db, ports }
    }

    async fn finish(self) {
        drop(self.ports);
        self.db.drop().await.expect("drop test database");
    }
}

fn issue_input(project: &str, title: &str) -> CreateIssueInput {
    CreateIssueInput {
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

async fn project(ports: &Arc<PgPorts>, key: &str) -> i32 {
    let store = ports.reader();
    create_project(
        store.as_ref(),
        CreateProjectInput {
            key: key.to_owned(),
            name: key.to_owned(),
            ..CreateProjectInput::default()
        },
    )
    .await
    .expect("create project")
    .id
}

async fn agent(ports: &Arc<PgPorts>, name: &str) {
    let store = ports.reader();
    create_agent(store.as_ref(), name)
        .await
        .expect("create agent");
}

async fn create(ports: &Arc<PgPorts>, input: CreateIssueInput) -> Issue {
    create_issue(ports.as_ref(), input)
        .await
        .expect("create issue")
}

async fn get(ports: &Arc<PgPorts>, key: &str) -> Issue {
    get_as(ports, key, None, None).await
}

async fn get_as(
    ports: &Arc<PgPorts>,
    key: &str,
    actor: Option<&str>,
    agent_name: Option<&str>,
) -> Issue {
    let store = ports.reader();
    get_issue(store.as_ref(), key, actor, agent_name)
        .await
        .expect("get issue")
}

async fn list_keys(
    ports: &Arc<PgPorts>,
    project_key: Option<&str>,
    status: Option<&str>,
) -> Vec<String> {
    let store = ports.reader();
    list_issues(
        store.as_ref(),
        Some(ListIssuesOptions {
            project: project_key.map(str::to_owned),
            status: status.map(str::to_owned),
            feature: None,
        }),
        None,
        None,
    )
    .await
    .expect("list issues")
    .into_iter()
    .map(|issue| issue.key)
    .collect()
}

async fn list_all(ports: &Arc<PgPorts>) -> Vec<Issue> {
    let store = ports.reader();
    list_issues(store.as_ref(), None, None, None)
        .await
        .expect("list issues")
}

async fn list_by_feature(
    ports: &Arc<PgPorts>,
    project_key: Option<&str>,
    feature: Option<&str>,
) -> AppResult<Vec<String>> {
    list_issues(
        ports.reader().as_ref(),
        Some(ListIssuesOptions {
            project: project_key.map(str::to_owned),
            status: None,
            feature: feature.map(str::to_owned),
        }),
        None,
        None,
    )
    .await
    .map(|issues| issues.into_iter().map(|issue| issue.key).collect())
}

async fn feature(ports: &Arc<PgPorts>, project_key: &str, title: &str) -> i32 {
    create_feature(
        ports.as_ref(),
        CreateFeatureInput {
            project: project_key.to_owned(),
            title: title.to_owned(),
            ..CreateFeatureInput::default()
        },
    )
    .await
    .expect("create feature")
    .number
}

fn update_input(key: &str) -> UpdateIssueInput {
    UpdateIssueInput {
        key: key.to_owned(),
        title: None,
        description: None,
        priority: None,
        spec: None,
        feature: None,
        parent: None,
        actor: None,
        agent: None,
    }
}

async fn count_rows(db: &TestDb, sql: &str) -> i64 {
    let mut connection = db.connect().await.expect("connect");
    let count = sqlx::query_scalar::<_, i64>(sql)
        .fetch_one(&mut connection)
        .await
        .expect("count rows");
    connection.close().await.expect("close");
    count
}

async fn events(ports: &Arc<PgPorts>, issue_id: i32) -> Vec<curved_domain::IssueEvent> {
    let store = ports.reader();
    store.events().list(issue_id).await.expect("list events")
}

fn kinds(events: &[curved_domain::IssueEvent]) -> Vec<EventKind> {
    events.iter().map(|event| event.kind).collect()
}

async fn set_status_raw(
    ports: &Arc<PgPorts>,
    issue_id: i32,
    status: Status,
    claimed_by: Option<&str>,
) {
    let store = ports.reader();
    store
        .issues()
        .update_status(UpdateIssueStatusInput {
            id: issue_id,
            status,
            claimed_by: claimed_by.map(str::to_owned),
        })
        .await
        .expect("set status");
}

async fn move_to(
    ports: &Arc<PgPorts>,
    key: &str,
    to: &str,
    actor: Option<&str>,
    agent_name: Option<&str>,
) -> AppResult<Issue> {
    move_issue(
        ports.as_ref(),
        MoveIssueInput {
            key: key.to_owned(),
            to: to.to_owned(),
            actor: actor.map(str::to_owned),
            agent: agent_name.map(str::to_owned),
            body: None,
        },
    )
    .await
}

async fn claim(
    ports: &Arc<PgPorts>,
    project_key: Option<&str>,
    agent_name: &str,
) -> AppResult<Issue> {
    claim_next(
        ports.as_ref(),
        &ClaimNextOptions {
            project: project_key.map(str::to_owned),
        },
        agent_name,
    )
    .await
}

async fn active_claim_keys(ports: &Arc<PgPorts>, agent_name: &str) -> Vec<String> {
    let store = ports.reader();
    store
        .issues()
        .find_active_claims(agent_name)
        .await
        .expect("active claims")
        .into_iter()
        .map(|claim| claim.key)
        .collect()
}

async fn count_events(db: &TestDb, issue_id: i32, kind: &str) -> i64 {
    let mut connection = db.connect().await.expect("connect");
    let count =
        sqlx::query_scalar("select count(*) from issue_events where issue_id = $1 and kind = $2")
            .bind(issue_id)
            .bind(kind)
            .fetch_one(&mut connection)
            .await
            .expect("count events");
    connection.close().await.expect("close");
    count
}

async fn mark_blocked_raw(db: &TestDb, issue_id: i32, reason: &str) {
    let mut connection = db.connect().await.expect("connect");
    sqlx::query("update issues set blocked_reason = $1 where id = $2")
        .bind(reason)
        .bind(issue_id)
        .execute(&mut connection)
        .await
        .expect("set blocked reason");
    connection.close().await.expect("close");
}

async fn archive(ports: &Arc<PgPorts>, key: &str, archived: bool) {
    update_project(
        ports.as_ref(),
        UpdateProjectInput {
            key: key.to_owned(),
            archived: Some(archived),
            ..UpdateProjectInput::default()
        },
    )
    .await
    .expect("archive project");
}

fn assert_code<T: std::fmt::Debug>(result: AppResult<T>, code: ErrorCode) -> String {
    match result {
        Ok(value) => panic!("expected {code}, got success: {value:?}"),
        Err(error) => {
            let service = service_error(&error)
                .unwrap_or_else(|| panic!("expected a service error, got {error}"));
            assert_eq!(service.code, code, "message: {}", service.message);
            service.message.clone()
        }
    }
}

fn assert_iso(value: &str) {
    assert_eq!(value.len(), 24, "timestamp {value:?}");
    assert!(value.ends_with('Z'), "timestamp {value:?}");
    assert_eq!(&value[4..5], "-");
    assert_eq!(&value[7..8], "-");
    assert_eq!(&value[10..11], "T");
    assert_eq!(&value[19..20], ".");
    assert!(
        value[20..23]
            .chars()
            .all(|character| character.is_ascii_digit())
    );
}

fn body_value(event: &curved_domain::IssueEvent) -> Value {
    serde_json::from_str(event.body.as_deref().expect("event body")).expect("json body")
}

// ---------------------------------------------------------------------------
// Issue creation, numbering, and parents
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue_numbering_is_per_project_without_zero_padding() {
    let fixture = Fixture::new("uc_issues_numbering").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "AAA").await;

    let mut numbers = Vec::new();
    for expected in 1..=11 {
        let issue = create(ports, issue_input("TAC", "Numbered")).await;
        assert_eq!(issue.key, format!("TAC-{expected}"));
        assert_eq!(issue.number, expected);
        numbers.push(issue.number);
    }
    assert_eq!(numbers[8], 9);
    assert_eq!(numbers[9], 10);
    assert_eq!(numbers[10], 11);

    let other = create(ports, issue_input("AAA", "Independent")).await;
    assert_eq!(other.key, "AAA-1");
    assert_eq!(other.number, 1);

    let next = create(ports, issue_input("TAC", "Back to TAC")).await;
    assert_eq!(next.key, "TAC-12");

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_issue_applies_defaults_and_appends_one_created_event() {
    let fixture = Fixture::new("uc_issues_defaults").await;
    let ports = &fixture.ports;
    let project_id = project(ports, "TAC").await;

    let issue = create(
        ports,
        CreateIssueInput {
            description: Some("details".to_owned()),
            ..issue_input("TAC", "  Fix the thing  ")
        },
    )
    .await;

    assert_eq!(issue.key, "TAC-1");
    assert_eq!(issue.number, 1);
    assert_eq!(issue.project_key, "TAC");
    assert_eq!(issue.project_id, project_id);
    assert_eq!(issue.title, "Fix the thing");
    assert_eq!(issue.description, "details");
    assert_eq!(issue.status, Status::Backlog);
    assert!(!issue.is_spec);
    assert_eq!(issue.priority.get(), 3);
    assert!(issue.parent_id.is_none());
    assert!(issue.parent_key.is_none());
    assert!(issue.blocked_reason.is_none());
    assert!(issue.claimed_by.is_none());
    assert!(issue.labels.is_empty());
    assert!(issue.relations.blocks.is_empty());
    assert!(issue.relations.blocked_by.is_empty());
    assert_iso(&issue.created_at);
    assert_iso(&issue.updated_at);

    let created = events(ports, issue.id).await;
    assert_eq!(created.len(), 1);
    let event = &created[0];
    assert_eq!(event.kind, EventKind::Created);
    assert_eq!(event.issue_id, issue.id);
    assert_eq!(event.actor_type, ActorType::Human);
    assert_eq!(event.from_status, None);
    assert_eq!(event.to_status, Some(Status::Backlog));
    assert_eq!(event.body, None);
    assert_iso(&event.created_at);

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_issue_rejects_invalid_input_and_unknown_references() {
    let fixture = Fixture::new("uc_issues_validation").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    for title in ["", "   "] {
        assert_code(
            create_issue(
                ports.as_ref(),
                CreateIssueInput {
                    title: title.to_owned(),
                    ..issue_input("TAC", "placeholder")
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }

    for priority in [0, 5] {
        assert_code(
            create_issue(
                ports.as_ref(),
                CreateIssueInput {
                    priority: Some(priority),
                    ..issue_input("TAC", "Priority")
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }

    assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                status: Some("nope".to_owned()),
                ..issue_input("TAC", "Status")
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                actor: Some("robot".to_owned()),
                ..issue_input("TAC", "Actor")
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        create_issue(ports.as_ref(), issue_input("tac", "Project")).await,
        ErrorCode::Validation,
    );
    assert_code(
        create_issue(ports.as_ref(), issue_input("ZZZ", "Missing project")).await,
        ErrorCode::NotFound,
    );
    assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                parent: Some("TAC-99".to_owned()),
                ..issue_input("TAC", "Missing parent")
            },
        )
        .await,
        ErrorCode::NotFound,
    );

    assert!(list_all(ports).await.is_empty());

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parent_rules_cover_same_project_missing_and_sealed_specs() {
    let fixture = Fixture::new("uc_issues_parent").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OPS").await;

    let parent = create(ports, issue_input("TAC", "Parent")).await;
    let child = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(1),
            parent: Some("TAC-0001".to_owned()),
            ..issue_input("TAC", "Child")
        },
    )
    .await;
    assert_eq!(child.status, Status::Todo);
    assert_eq!(child.priority.get(), 1);
    assert_eq!(child.parent_id, Some(parent.id));
    assert_eq!(child.parent_key.as_deref(), Some(parent.key.as_str()));
    assert_eq!(child.number, 2);

    let message = assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                parent: Some(parent.key.clone()),
                ..issue_input("OPS", "Cross-project child")
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert!(
        message.contains("is in project \"TAC\", not \"OPS\""),
        "{message}"
    );
    assert_eq!(
        list_keys(ports, Some("OPS"), None).await,
        Vec::<String>::new()
    );

    let sealed = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Sealed spec")
        },
    )
    .await;
    move_to(ports, &sealed.key, "in_progress", Some("human"), None)
        .await
        .expect("start spec");
    move_to(ports, &sealed.key, "done", Some("human"), None)
        .await
        .expect("finish spec");

    let message = assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                parent: Some(sealed.key.clone()),
                ..issue_input("TAC", "Late child")
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert!(message.contains(&sealed.key), "{message}");

    let regular = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Regular parent")
        },
    )
    .await;
    for to in ["in_progress", "in_review", "done"] {
        move_to(ports, &regular.key, to, Some("human"), None)
            .await
            .expect("finish regular parent");
    }
    let accepted = create(
        ports,
        CreateIssueInput {
            parent: Some(regular.key.clone()),
            ..issue_input("TAC", "Regular child")
        },
    )
    .await;
    assert_eq!(accepted.parent_key.as_deref(), Some(regular.key.as_str()));

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn update_parent_sets_clears_and_guards_hierarchy() {
    let fixture = Fixture::new("uc_issues_reparent").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OPS").await;

    let a = create(ports, issue_input("TAC", "Parent A")).await;
    let b = create(ports, issue_input("TAC", "Parent B")).await;
    let c = create(
        ports,
        CreateIssueInput {
            parent: Some(a.key.clone()),
            ..issue_input("TAC", "Child C")
        },
    )
    .await;
    let other = create(ports, issue_input("OPS", "Other project")).await;

    let set = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            parent: Some(Some("TAC-0002".to_owned())),
            ..update_input(&c.key)
        },
    )
    .await
    .expect("set parent");
    assert_eq!(set.parent_id, Some(b.id));
    assert_eq!(set.parent_key.as_deref(), Some(b.key.as_str()));
    assert_eq!(events(ports, c.id).await.len(), 1);

    let omitted = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            title: Some("Renamed child".to_owned()),
            ..update_input(&c.key)
        },
    )
    .await
    .expect("edit title leaves parent");
    assert_eq!(omitted.parent_id, Some(b.id));
    assert_eq!(omitted.parent_key.as_deref(), Some(b.key.as_str()));
    assert_eq!(events(ports, c.id).await.len(), 1);

    let same = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            parent: Some(Some(b.key.clone())),
            ..update_input(&c.key)
        },
    )
    .await
    .expect("repeat parent is a no-op");
    assert_eq!(same.parent_id, Some(b.id));
    assert_eq!(events(ports, c.id).await.len(), 1);

    let cleared = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            parent: Some(None),
            ..update_input(&c.key)
        },
    )
    .await
    .expect("clear parent");
    assert!(cleared.parent_id.is_none());
    assert!(cleared.parent_key.is_none());

    let cleared_again = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            parent: Some(None),
            ..update_input(&c.key)
        },
    )
    .await
    .expect("clear absent parent is a no-op");
    assert!(cleared_again.parent_id.is_none());
    assert_eq!(events(ports, c.id).await.len(), 1);

    let message = assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some("TAC-0001".to_owned())),
                ..update_input(&a.key)
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_eq!(message, "issue \"TAC-1\" cannot be its own parent");

    let message = assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some("TAC-99".to_owned())),
                ..update_input(&a.key)
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_eq!(message, "parent issue \"TAC-99\" not found");

    let message = assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some(other.key.clone())),
                ..update_input(&a.key)
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_eq!(
        message,
        format!(
            "parent issue \"{}\" is in project \"OPS\", not \"TAC\"",
            other.key
        )
    );

    assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some("not-a-key".to_owned())),
                ..update_input(&a.key)
            },
        )
        .await,
        ErrorCode::Validation,
    );

    let reattached = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            parent: Some(Some(a.key.clone())),
            ..update_input(&c.key)
        },
    )
    .await
    .expect("reattach child");
    assert_eq!(reattached.parent_id, Some(a.id));
    let message = assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some(c.key.clone())),
                ..update_input(&a.key)
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_eq!(
        message,
        format!(
            "parent issue \"{}\" is a descendant of issue \"{}\"",
            c.key, a.key
        )
    );
    assert!(get(ports, &a.key).await.parent_id.is_none());
    assert_eq!(get(ports, &c.key).await.parent_id, Some(a.id));
    assert_eq!(events(ports, c.id).await.len(), 1);

    let spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Sealed spec")
        },
    )
    .await;
    let spec_child = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            parent: Some(spec.key.clone()),
            ..issue_input("TAC", "Spec child")
        },
    )
    .await;
    set_status_raw(ports, spec_child.id, Status::Done, None).await;
    move_to(ports, &spec.key, "in_progress", Some("human"), None)
        .await
        .expect("start spec");
    move_to(ports, &spec.key, "done", Some("human"), None)
        .await
        .expect("finish spec");
    let spec_events_before = events(ports, spec_child.id).await.len();

    let unchanged = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            parent: Some(Some(spec.key.clone())),
            ..update_input(&spec_child.key)
        },
    )
    .await
    .expect("repeat sealed parent is allowed");
    assert_eq!(unchanged.parent_id, Some(spec.id));
    assert_eq!(events(ports, spec_child.id).await.len(), spec_events_before);

    let cleared_sealed = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            parent: Some(None),
            ..update_input(&spec_child.key)
        },
    )
    .await
    .expect("clear sealed parent is allowed");
    assert!(cleared_sealed.parent_id.is_none());

    let message = assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some(spec.key.clone())),
                ..update_input(&spec_child.key)
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_eq!(
        message,
        format!(
            "cannot add a child to spec \"{}\" while it is done",
            spec.key
        )
    );
    assert!(get(ports, &spec_child.key).await.parent_id.is_none());

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spec_creation_is_human_only_and_starts_in_todo() {
    let fixture = Fixture::new("uc_issues_spec_create").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    for status in ["backlog", "in_review"] {
        assert_code(
            create_issue(
                ports.as_ref(),
                CreateIssueInput {
                    spec: true,
                    status: Some(status.to_owned()),
                    ..issue_input("TAC", "Non-todo spec")
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }
    for actor in ["agent", "git"] {
        assert_code(
            create_issue(
                ports.as_ref(),
                CreateIssueInput {
                    spec: true,
                    actor: Some(actor.to_owned()),
                    ..issue_input("TAC", "Non-human spec")
                },
            )
            .await,
            ErrorCode::ForbiddenTransition,
        );
    }
    assert!(list_all(ports).await.is_empty());

    let spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Spec")
        },
    )
    .await;
    assert_eq!(spec.status, Status::Todo);
    assert!(spec.is_spec);
    assert!(spec.claimed_by.is_none());
    assert_eq!(spec.allowed_transitions, vec![Status::InProgress]);

    let regular = create(ports, issue_input("TAC", "Regular")).await;
    assert_eq!(regular.status, Status::Backlog);
    assert!(!regular.is_spec);

    let explicit = create(
        ports,
        CreateIssueInput {
            spec: true,
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Explicit todo spec")
        },
    )
    .await;
    assert_eq!(explicit.status, Status::Todo);

    let spec_events = events(ports, spec.id).await;
    assert_eq!(kinds(&spec_events), vec![EventKind::Created]);
    assert_eq!(spec_events[0].to_status, Some(Status::Todo));

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn list_issues_orders_by_project_then_number_and_filters() {
    let fixture = Fixture::new("uc_issues_list").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "AAA").await;

    let tac_backlog = create(ports, issue_input("TAC", "TAC backlog")).await;
    let tac_todo = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "TAC todo")
        },
    )
    .await;
    let _aaa_todo = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("AAA", "AAA todo")
        },
    )
    .await;

    assert_eq!(
        list_keys(ports, None, None).await,
        vec!["AAA-1", "TAC-1", "TAC-2"]
    );
    assert_eq!(
        list_keys(ports, Some("TAC"), None).await,
        vec!["TAC-1", "TAC-2"]
    );
    assert_eq!(
        list_keys(ports, None, Some("todo")).await,
        vec!["AAA-1", "TAC-2"]
    );
    assert_eq!(
        list_keys(ports, Some("TAC"), Some("todo")).await,
        vec![tac_todo.key.clone()]
    );
    assert_eq!(
        list_keys(ports, None, Some("backlog")).await,
        vec![tac_backlog.key.clone()]
    );

    assert_code(
        list_issues(
            ports.reader().as_ref(),
            Some(ListIssuesOptions {
                project: Some("ZZZ".to_owned()),
                status: None,
                feature: None,
            }),
            None,
            None,
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        list_issues(
            ports.reader().as_ref(),
            Some(ListIssuesOptions {
                project: Some("tac".to_owned()),
                status: None,
                feature: None,
            }),
            None,
            None,
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        list_issues(
            ports.reader().as_ref(),
            Some(ListIssuesOptions {
                project: None,
                status: Some("nope".to_owned()),
                feature: None,
            }),
            None,
            None,
        )
        .await,
        ErrorCode::Validation,
    );

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Issue features
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_issue_relates_a_feature_and_spec_payloads_carry_it() {
    let fixture = Fixture::new("uc_issues_feature_create").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OPS").await;
    assert_eq!(feature(ports, "TAC", "  Auth  ").await, 1);
    assert_eq!(feature(ports, "TAC", "Billing").await, 2);

    let issue = create(
        ports,
        CreateIssueInput {
            feature: Some(1),
            ..issue_input("TAC", "Password reset")
        },
    )
    .await;
    assert_eq!(
        issue.feature,
        Some(IssueFeature {
            number: 1,
            title: "Auth".to_owned(),
            status: FeatureStatus::Planned,
        })
    );
    let payload = serde_json::to_value(&issue).expect("serialize issue");
    assert_eq!(
        payload["feature"],
        json!({"number": 1, "title": "Auth", "status": "planned"})
    );
    let keys: Vec<&str> = payload
        .as_object()
        .expect("object payload")
        .keys()
        .map(String::as_str)
        .collect();
    let position = |name: &str| {
        keys.iter()
            .position(|key| *key == name)
            .unwrap_or_else(|| panic!("{name} missing from payload"))
    };
    assert_eq!(position("feature"), position("relations") + 1);
    assert_eq!(
        kinds(&events(ports, issue.id).await),
        vec![EventKind::Created]
    );

    let spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            feature: Some(2),
            ..issue_input("TAC", "Billing spec")
        },
    )
    .await;
    assert!(spec.is_spec);
    assert_eq!(
        spec.feature,
        Some(IssueFeature {
            number: 2,
            title: "Billing".to_owned(),
            status: FeatureStatus::Planned,
        })
    );
    assert_eq!(get(ports, &spec.key).await.feature, spec.feature);

    let unlinked = create(ports, issue_input("TAC", "No feature")).await;
    assert!(unlinked.feature.is_none());
    assert_eq!(
        serde_json::to_value(&unlinked).expect("serialize")["feature"],
        Value::Null
    );

    let message = assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                feature: Some(1),
                ..issue_input("OPS", "Cross project")
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_eq!(message, "feature F1 not found in project \"OPS\"");

    let message = assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                feature: Some(9),
                ..issue_input("TAC", "Unknown feature")
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_eq!(message, "feature F9 not found in project \"TAC\"");

    for (raw, echoed) in [
        (0_i64, "0"),
        (-3, "-3"),
        (i64::from(i32::MAX) + 1, "2147483648"),
    ] {
        let message = assert_code(
            create_issue(
                ports.as_ref(),
                CreateIssueInput {
                    feature: Some(raw),
                    ..issue_input("TAC", "Invalid feature")
                },
            )
            .await,
            ErrorCode::Validation,
        );
        assert_eq!(
            message,
            format!("feature number must be a positive integer, got \"{echoed}\"")
        );
    }

    assert_eq!(
        list_keys(ports, Some("TAC"), None).await,
        vec!["TAC-1", "TAC-2", "TAC-3"]
    );

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn list_issues_filters_by_feature_and_reports_filter_errors() {
    let fixture = Fixture::new("uc_issues_feature_list").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OPS").await;
    feature(ports, "TAC", "Auth").await;
    feature(ports, "TAC", "Billing").await;
    feature(ports, "OPS", "Ops auth").await;

    let auth = create(
        ports,
        CreateIssueInput {
            feature: Some(1),
            ..issue_input("TAC", "Auth task")
        },
    )
    .await;
    let auth_todo = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            feature: Some(1),
            ..issue_input("TAC", "Auth todo")
        },
    )
    .await;
    let billing = create(
        ports,
        CreateIssueInput {
            feature: Some(2),
            ..issue_input("TAC", "Billing task")
        },
    )
    .await;
    create(ports, issue_input("TAC", "Loose task")).await;
    let ops = create(
        ports,
        CreateIssueInput {
            feature: Some(1),
            ..issue_input("OPS", "Ops task")
        },
    )
    .await;

    assert_eq!(
        list_by_feature(ports, Some("TAC"), Some("1"))
            .await
            .expect("filter TAC F1"),
        vec![auth.key.clone(), auth_todo.key.clone()]
    );
    assert_eq!(
        list_by_feature(ports, Some("TAC"), Some("2"))
            .await
            .expect("filter TAC F2"),
        vec![billing.key.clone()]
    );
    assert_eq!(
        list_by_feature(ports, Some("OPS"), Some("1"))
            .await
            .expect("filter OPS F1"),
        vec![ops.key.clone()]
    );

    let message = assert_code(
        list_by_feature(ports, None, Some("1")).await,
        ErrorCode::Validation,
    );
    assert_eq!(message, "feature filter requires project");

    for raw in ["nope", "0", "-2", "2147483648", "1.5"] {
        let message = assert_code(
            list_by_feature(ports, Some("TAC"), Some(raw)).await,
            ErrorCode::Validation,
        );
        assert_eq!(
            message,
            format!("feature number must be a positive integer, got \"{raw}\"")
        );
    }

    let message = assert_code(
        list_by_feature(ports, Some("TAC"), Some("9")).await,
        ErrorCode::NotFound,
    );
    assert_eq!(message, "feature F9 not found in project \"TAC\"");
    let message = assert_code(
        list_by_feature(ports, Some("ZZZ"), Some("1")).await,
        ErrorCode::NotFound,
    );
    assert_eq!(message, "feature F1 not found in project \"ZZZ\"");

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn update_issue_sets_and_clears_the_feature_link_with_one_event() {
    let fixture = Fixture::new("uc_issues_feature_update").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    feature(ports, "TAC", "Auth").await;
    feature(ports, "TAC", "Billing").await;

    let issue = create(ports, issue_input("TAC", "Relate me")).await;
    assert!(issue.feature.is_none());

    let linked = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            feature: Some(Some(1)),
            ..update_input(&issue.key)
        },
    )
    .await
    .expect("link feature");
    assert_eq!(
        linked.feature,
        Some(IssueFeature {
            number: 1,
            title: "Auth".to_owned(),
            status: FeatureStatus::Planned,
        })
    );
    let after = events(ports, issue.id).await;
    assert_eq!(kinds(&after), vec![EventKind::Created, EventKind::Feature]);
    assert_eq!(after[1].actor_type, ActorType::Human);
    assert_eq!(after[1].from_status, None);
    assert_eq!(after[1].to_status, None);
    assert_eq!(after[1].body.as_deref(), Some("linked to F1"));

    let same = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            feature: Some(Some(1)),
            ..update_input(&issue.key)
        },
    )
    .await
    .expect("relink same feature");
    assert_eq!(same.feature, linked.feature);
    assert_eq!(events(ports, issue.id).await.len(), 2);

    let edited = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            title: Some("Renamed".to_owned()),
            ..update_input(&issue.key)
        },
    )
    .await
    .expect("edit title");
    assert_eq!(edited.title, "Renamed");
    assert_eq!(edited.feature, linked.feature);
    assert_eq!(events(ports, issue.id).await.len(), 2);

    let switched = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            feature: Some(Some(2)),
            ..update_input(&issue.key)
        },
    )
    .await
    .expect("switch feature");
    assert_eq!(switched.feature.as_ref().map(|found| found.number), Some(2));
    let after = events(ports, issue.id).await;
    assert_eq!(
        kinds(&after),
        vec![EventKind::Created, EventKind::Feature, EventKind::Feature]
    );
    assert_eq!(after[2].body.as_deref(), Some("linked to F2"));

    let cleared = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            feature: Some(None),
            ..update_input(&issue.key)
        },
    )
    .await
    .expect("clear feature");
    assert!(cleared.feature.is_none());
    let after = events(ports, issue.id).await;
    assert_eq!(
        kinds(&after),
        vec![
            EventKind::Created,
            EventKind::Feature,
            EventKind::Feature,
            EventKind::Feature
        ]
    );
    assert_eq!(after[3].body.as_deref(), Some("unlinked"));
    assert!(get(ports, &issue.key).await.feature.is_none());

    let message = assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                feature: Some(Some(9)),
                ..update_input(&issue.key)
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_eq!(message, "feature F9 not found in project \"TAC\"");
    assert_eq!(events(ports, issue.id).await.len(), 4);
    assert!(get(ports, &issue.key).await.feature.is_none());

    for (raw, echoed) in [(0_i64, "0"), (i64::from(i32::MAX) + 1, "2147483648")] {
        let message = assert_code(
            update_issue(
                ports.as_ref(),
                UpdateIssueInput {
                    feature: Some(Some(raw)),
                    ..update_input(&issue.key)
                },
            )
            .await,
            ErrorCode::Validation,
        );
        assert_eq!(
            message,
            format!("feature number must be a positive integer, got \"{echoed}\"")
        );
    }
    assert_eq!(events(ports, issue.id).await.len(), 4);

    let message = assert_code(
        update_issue(ports.as_ref(), update_input(&issue.key)).await,
        ErrorCode::Validation,
    );
    assert_eq!(
        message,
        "at least one of title, description, priority, spec, feature, or parent is required"
    );

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_a_project_removes_linked_issues_and_features() {
    let fixture = Fixture::new("uc_issues_feature_delete").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OPS").await;
    feature(ports, "TAC", "Auth").await;
    let issue = create(
        ports,
        CreateIssueInput {
            feature: Some(1),
            ..issue_input("TAC", "Linked")
        },
    )
    .await;
    let spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            feature: Some(1),
            ..issue_input("TAC", "Linked spec")
        },
    )
    .await;
    let kept = create(ports, issue_input("OPS", "Kept")).await;

    delete_project(
        ports.as_ref(),
        DeleteProjectInput {
            key: "TAC".to_owned(),
            confirm_key: "TAC".to_owned(),
            ..DeleteProjectInput::default()
        },
    )
    .await
    .expect("delete project");

    assert_eq!(
        count_rows(&fixture.db, "select count(*) from project_features").await,
        0
    );
    assert_eq!(
        count_rows(&fixture.db, "select count(*) from issues").await,
        1
    );
    assert_eq!(count_events(&fixture.db, issue.id, "created").await, 0);
    assert_eq!(count_events(&fixture.db, spec.id, "created").await, 0);
    assert_eq!(count_events(&fixture.db, kept.id, "created").await, 1);
    assert_code(
        get_issue(ports.reader().as_ref(), &issue.key, None, None).await,
        ErrorCode::NotFound,
    );
    assert_code(
        get_issue(ports.reader().as_ref(), &spec.key, None, None).await,
        ErrorCode::NotFound,
    );
    assert_eq!(get(ports, &kept.key).await.key, kept.key);

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn get_issue_canonicalizes_keys_and_reports_actor_relative_transitions() {
    let fixture = Fixture::new("uc_issues_get").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    agent(ports, "agent-1").await;
    agent(ports, "agent-2").await;

    for index in 1..=14 {
        create(ports, issue_input("TAC", &format!("Issue {index}"))).await;
    }

    let padded = get(ports, "TAC-014").await;
    assert_eq!(padded.key, "TAC-14");
    assert_eq!(padded.number, 14);

    assert_code(
        get_issue(ports.reader().as_ref(), "tac-1", None, None).await,
        ErrorCode::Validation,
    );
    assert_code(
        get_issue(ports.reader().as_ref(), "TAC-99", None, None).await,
        ErrorCode::NotFound,
    );

    let backlog = create(ports, issue_input("TAC", "Backlog")).await;
    assert_eq!(backlog.allowed_transitions, vec![Status::Todo]);

    let todo = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Todo")
        },
    )
    .await;
    assert_eq!(
        get(ports, &todo.key).await.allowed_transitions,
        vec![Status::Backlog, Status::InProgress]
    );
    assert_eq!(
        get_as(ports, &todo.key, Some("agent"), Some("agent-1"))
            .await
            .allowed_transitions,
        vec![Status::InProgress]
    );

    let claimed = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Claimed")
        },
    )
    .await;
    move_to(
        ports,
        &claimed.key,
        "in_progress",
        Some("agent"),
        Some("agent-1"),
    )
    .await
    .expect("claim");
    assert_eq!(
        get_as(ports, &claimed.key, Some("agent"), Some("agent-1"))
            .await
            .allowed_transitions,
        vec![Status::Todo, Status::InReview]
    );
    assert!(
        get_as(ports, &claimed.key, Some("agent"), Some("agent-2"))
            .await
            .allowed_transitions
            .is_empty()
    );
    assert_eq!(
        get_as(ports, &claimed.key, Some("human"), None)
            .await
            .allowed_transitions,
        vec![Status::Todo, Status::InReview]
    );

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timeline_returns_ascending_events_and_children() {
    let fixture = Fixture::new("uc_issues_timeline").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let parent = create(ports, issue_input("TAC", "Parent")).await;
    let first = create(
        ports,
        CreateIssueInput {
            parent: Some(parent.key.clone()),
            ..issue_input("TAC", "First child")
        },
    )
    .await;
    let second = create(
        ports,
        CreateIssueInput {
            parent: Some(parent.key.clone()),
            ..issue_input("TAC", "Second child")
        },
    )
    .await;

    comment_on_issue(
        ports.as_ref(),
        CommentInput {
            key: parent.key.clone(),
            body: "timeline note".to_owned(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("comment");

    let timeline = get_issue_timeline(ports.reader().as_ref(), &parent.key, None, None)
        .await
        .expect("timeline");
    assert_eq!(timeline.issue, get(ports, &parent.key).await);
    assert_eq!(
        timeline.children,
        vec![
            IssueRef {
                key: first.key.clone(),
                title: first.title.clone(),
                status: Status::Backlog,
            },
            IssueRef {
                key: second.key.clone(),
                title: second.title.clone(),
                status: Status::Backlog,
            },
        ]
    );
    assert_eq!(
        kinds(&timeline.events),
        vec![EventKind::Created, EventKind::Comment]
    );
    let ids: Vec<i64> = timeline.events.iter().map(|event| event.id).collect();
    let mut ascending = ids.clone();
    ascending.sort();
    assert_eq!(ids, ascending);

    assert_code(
        get_issue_timeline(ports.reader().as_ref(), "TAC-99", None, None).await,
        ErrorCode::NotFound,
    );

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Updates and spec marking
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn update_issue_edits_fields_without_events_and_appends_spec_events() {
    let fixture = Fixture::new("uc_issues_update").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Original")
        },
    )
    .await;

    let updated = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            key: issue.key.clone(),
            title: Some("  Revised title  ".to_owned()),
            description: None,
            priority: None,
            spec: None,
            feature: None,
            parent: None,
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("update title");
    assert_eq!(updated.id, issue.id);
    assert_eq!(updated.key, issue.key);
    assert_eq!(updated.title, "Revised title");
    assert_eq!(updated.description, issue.description);
    assert_eq!(events(ports, issue.id).await.len(), 1);

    let edited = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            key: "TAC-0001".to_owned(),
            title: None,
            description: Some(String::new()),
            priority: Some(1),
            spec: None,
            feature: None,
            parent: None,
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("update fields");
    assert_eq!(edited.description, "");
    assert_eq!(edited.priority.get(), 1);
    assert_eq!(edited.title, "Revised title");

    assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                key: issue.key.clone(),
                title: Some("Agent edit".to_owned()),
                description: None,
                priority: None,
                spec: None,
                feature: None,
                parent: None,
                actor: Some("agent".to_owned()),
                agent: Some("bot".to_owned()),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );
    assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                key: issue.key.clone(),
                title: Some("System edit".to_owned()),
                description: None,
                priority: None,
                spec: None,
                feature: None,
                parent: None,
                actor: Some("system".to_owned()),
                agent: None,
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );
    assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                key: issue.key.clone(),
                title: None,
                description: None,
                priority: None,
                spec: None,
                feature: None,
                parent: None,
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                key: "TAC-99".to_owned(),
                title: Some("Missing".to_owned()),
                description: None,
                priority: None,
                spec: None,
                feature: None,
                parent: None,
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_eq!(get(ports, &issue.key).await.title, "Revised title");

    let toggled = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Spec toggle")
        },
    )
    .await;
    let marked = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            key: toggled.key.clone(),
            title: None,
            description: None,
            priority: None,
            spec: Some(true),
            feature: None,
            parent: None,
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("mark spec");
    assert!(marked.is_spec);
    assert_eq!(marked.status, Status::Todo);

    let marked_events = events(ports, toggled.id).await;
    assert_eq!(
        kinds(&marked_events),
        vec![EventKind::Created, EventKind::Spec]
    );
    let spec_event = &marked_events[1];
    assert_eq!(spec_event.body.as_deref(), Some("marked as spec"));
    assert_eq!(spec_event.actor_type, ActorType::Human);
    assert_eq!(spec_event.from_status, None);
    assert_eq!(spec_event.to_status, None);

    let unmarked = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            key: toggled.key.clone(),
            title: None,
            description: None,
            priority: None,
            spec: Some(false),
            feature: None,
            parent: None,
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("unmark spec");
    assert!(!unmarked.is_spec);
    assert_eq!(unmarked.status, Status::Todo);
    let unmarked_events = events(ports, toggled.id).await;
    assert_eq!(
        kinds(&unmarked_events),
        vec![EventKind::Created, EventKind::Spec, EventKind::Spec]
    );
    assert_eq!(unmarked_events[2].body.as_deref(), Some("unmarked"));

    let in_review = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "In review")
        },
    )
    .await;
    set_status_raw(ports, in_review.id, Status::InReview, None).await;
    let before = events(ports, in_review.id).await.len();
    let message = assert_code(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                key: in_review.key.clone(),
                title: None,
                description: None,
                priority: None,
                spec: Some(true),
                feature: None,
                parent: None,
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert!(message.contains("in_review"), "{message}");
    assert_eq!(events(ports, in_review.id).await.len(), before);
    assert!(!get(ports, &in_review.key).await.is_spec);

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn marking_a_backlog_issue_normalizes_to_todo_with_the_pre_mark_graph() {
    let fixture = Fixture::new("uc_issues_spec_normalize").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let issue = create(ports, issue_input("TAC", "Backlog spec candidate")).await;
    let marked = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            key: issue.key.clone(),
            title: None,
            description: None,
            priority: None,
            spec: Some(true),
            feature: None,
            parent: None,
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("mark spec");
    assert_eq!(marked.status, Status::Todo);
    assert!(marked.is_spec);
    assert!(marked.claimed_by.is_none());

    let marked_events = events(ports, issue.id).await;
    assert_eq!(
        kinds(&marked_events),
        vec![EventKind::Created, EventKind::Spec, EventKind::Status]
    );
    assert_eq!(marked_events[1].body.as_deref(), Some("marked as spec"));
    assert_eq!(marked_events[1].actor_type, ActorType::Human);
    assert_eq!(marked_events[1].from_status, None);
    assert_eq!(marked_events[1].to_status, None);
    assert_eq!(marked_events[2].kind, EventKind::Status);
    assert_eq!(marked_events[2].from_status, Some(Status::Backlog));
    assert_eq!(marked_events[2].to_status, Some(Status::Todo));
    assert_eq!(marked_events[2].actor_type, ActorType::Human);
    assert_eq!(marked_events[2].body, None);

    agent(ports, "worker").await;
    let claimed = create(ports, issue_input("TAC", "Claimed backlog")).await;
    set_status_raw(ports, claimed.id, Status::Backlog, Some("worker")).await;
    let normalized = update_issue(
        ports.as_ref(),
        UpdateIssueInput {
            key: claimed.key.clone(),
            title: None,
            description: None,
            priority: None,
            spec: Some(true),
            feature: None,
            parent: None,
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("mark claimed spec");
    assert_eq!(normalized.status, Status::Todo);
    assert!(normalized.claimed_by.is_none());
    assert!(get(ports, &claimed.key).await.claimed_by.is_none());
    assert_eq!(
        kinds(&events(ports, claimed.id).await),
        vec![EventKind::Created, EventKind::Spec, EventKind::Status]
    );

    for status in [Status::Todo, Status::InProgress, Status::Done] {
        let issue = create(ports, issue_input("TAC", "Already positioned")).await;
        set_status_raw(ports, issue.id, status, None).await;
        let before = events(ports, issue.id).await.len();
        let marked = update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                key: issue.key.clone(),
                title: None,
                description: None,
                priority: None,
                spec: Some(true),
                feature: None,
                parent: None,
                actor: None,
                agent: None,
            },
        )
        .await
        .expect("mark spec");
        assert!(marked.is_spec);
        assert_eq!(marked.status, status);
        let after = events(ports, issue.id).await;
        assert_eq!(after.len(), before + 1);
        assert_eq!(kinds(&after), vec![EventKind::Created, EventKind::Spec]);
        assert_eq!(after[1].body.as_deref(), Some("marked as spec"));
    }

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Moves
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn move_claim_column_follows_the_target_status() {
    let fixture = Fixture::new("uc_issues_move_claim").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    agent(ports, "agent-1").await;

    let issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Claimed chain")
        },
    )
    .await;
    let started = move_to(
        ports,
        &issue.key,
        "in_progress",
        Some("agent"),
        Some("agent-1"),
    )
    .await
    .expect("claim");
    assert_eq!(started.claimed_by.as_deref(), Some("agent-1"));
    let review = move_to(
        ports,
        &issue.key,
        "in_review",
        Some("agent"),
        Some("agent-1"),
    )
    .await
    .expect("review");
    assert_eq!(review.claimed_by.as_deref(), Some("agent-1"));
    let done = move_to(ports, &issue.key, "done", Some("human"), None)
        .await
        .expect("done");
    assert_eq!(done.claimed_by.as_deref(), Some("agent-1"));
    let reopened = move_to(ports, &issue.key, "todo", Some("human"), None)
        .await
        .expect("reopen");
    assert_eq!(reopened.claimed_by, None);

    let chain = events(ports, issue.id).await;
    assert_eq!(
        kinds(&chain),
        vec![
            EventKind::Created,
            EventKind::Status,
            EventKind::Status,
            EventKind::Status,
            EventKind::Status,
        ]
    );
    assert_eq!(chain[4].from_status, Some(Status::Done));
    assert_eq!(chain[4].to_status, Some(Status::Todo));

    let human_start = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Human start")
        },
    )
    .await;
    let in_progress = move_to(ports, &human_start.key, "in_progress", Some("human"), None)
        .await
        .expect("human start");
    assert_eq!(in_progress.claimed_by, None);

    let triaged = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Back to backlog")
        },
    )
    .await;
    let backlog = move_to(ports, &triaged.key, "backlog", Some("human"), None)
        .await
        .expect("backlog");
    assert_eq!(backlog.status, Status::Backlog);
    assert_eq!(backlog.claimed_by, None);

    let body_issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Body issue")
        },
    )
    .await;
    let moved = move_issue(
        ports.as_ref(),
        MoveIssueInput {
            key: body_issue.key.clone(),
            to: "in_progress".to_owned(),
            actor: Some("human".to_owned()),
            agent: None,
            body: Some("  starting work  ".to_owned()),
        },
    )
    .await
    .expect("move with body");
    assert_eq!(moved.claimed_by, None);
    let body_events = events(ports, body_issue.id).await;
    assert_eq!(body_events.len(), 2);
    assert_eq!(body_events[1].kind, EventKind::Status);
    assert_eq!(body_events[1].body.as_deref(), Some("starting work"));

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn move_enforces_the_edge_graph_and_actor_authority() {
    let fixture = Fixture::new("uc_issues_move_errors").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    agent(ports, "agent-1").await;
    agent(ports, "agent-2").await;

    let issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Transition target")
        },
    )
    .await;
    assert_code(
        move_to(ports, &issue.key, "done", Some("human"), None).await,
        ErrorCode::IllegalTransition,
    );
    assert_eq!(get(ports, &issue.key).await.status, Status::Todo);
    assert_eq!(events(ports, issue.id).await.len(), 1);

    let owned = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Owned review")
        },
    )
    .await;
    move_to(
        ports,
        &owned.key,
        "in_progress",
        Some("agent"),
        Some("agent-1"),
    )
    .await
    .expect("claim");
    move_to(
        ports,
        &owned.key,
        "in_review",
        Some("agent"),
        Some("agent-1"),
    )
    .await
    .expect("review");
    assert_code(
        move_to(ports, &owned.key, "done", Some("agent"), Some("agent-1")).await,
        ErrorCode::ForbiddenTransition,
    );
    let owned_now = get(ports, &owned.key).await;
    assert_eq!(owned_now.status, Status::InReview);
    assert_eq!(owned_now.claimed_by.as_deref(), Some("agent-1"));

    let unclaimed = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Unclaimed in progress")
        },
    )
    .await;
    set_status_raw(ports, unclaimed.id, Status::InProgress, None).await;
    assert_code(
        move_to(
            ports,
            &unclaimed.key,
            "in_review",
            Some("agent"),
            Some("agent-1"),
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );

    let foreign = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Foreign claim")
        },
    )
    .await;
    move_to(
        ports,
        &foreign.key,
        "in_progress",
        Some("agent"),
        Some("agent-2"),
    )
    .await
    .expect("agent-2 claims");
    assert_code(
        move_to(ports, &foreign.key, "todo", Some("agent"), Some("agent-1")).await,
        ErrorCode::ForbiddenTransition,
    );
    assert_eq!(
        get(ports, &foreign.key).await.claimed_by.as_deref(),
        Some("agent-2")
    );
    assert_eq!(
        move_to(ports, &foreign.key, "todo", Some("agent"), Some("agent-2"))
            .await
            .expect("owner releases")
            .claimed_by,
        None
    );

    let git_issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Git review")
        },
    )
    .await;
    set_status_raw(ports, git_issue.id, Status::InProgress, None).await;
    let git_review = move_to(ports, &git_issue.key, "in_review", Some("git"), None)
        .await
        .expect("git review");
    assert_eq!(git_review.status, Status::InReview);
    let git_done = move_to(ports, &git_issue.key, "done", Some("git"), None)
        .await
        .expect("git done");
    assert_eq!(git_done.status, Status::Done);
    let git_events = events(ports, git_issue.id).await;
    assert_eq!(git_events[1].actor_type, ActorType::Git);
    assert_eq!(git_events[1].from_status, Some(Status::InProgress));
    assert_eq!(git_events[1].to_status, Some(Status::InReview));
    assert_eq!(git_events[2].actor_type, ActorType::Git);
    assert_eq!(git_events[2].from_status, Some(Status::InReview));
    assert_eq!(git_events[2].to_status, Some(Status::Done));

    let git_todo = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Git claim")
        },
    )
    .await;
    assert_code(
        move_to(ports, &git_todo.key, "in_progress", Some("git"), None).await,
        ErrorCode::ForbiddenTransition,
    );
    assert_eq!(get(ports, &git_todo.key).await.claimed_by, None);

    let system_issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "System move")
        },
    )
    .await;
    assert_code(
        move_to(ports, &system_issue.key, "backlog", Some("system"), None).await,
        ErrorCode::ForbiddenTransition,
    );
    assert_code(
        move_to(
            ports,
            &system_issue.key,
            "in_progress",
            Some("system"),
            None,
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );
    assert_eq!(get(ports, &system_issue.key).await.status, Status::Todo);

    assert_code(
        move_to(ports, "TAC-99", "in_progress", Some("human"), None).await,
        ErrorCode::NotFound,
    );
    assert_code(
        move_to(ports, &system_issue.key, "nope", Some("human"), None).await,
        ErrorCode::Validation,
    );
    assert_code(
        move_to(ports, &system_issue.key, "in_progress", Some("robot"), None).await,
        ErrorCode::Validation,
    );
    assert_code(
        move_to(ports, &system_issue.key, "in_progress", Some("agent"), None).await,
        ErrorCode::Validation,
    );
    assert_code(
        move_to(
            ports,
            &system_issue.key,
            "in_progress",
            Some("human"),
            Some("agent-1"),
        )
        .await,
        ErrorCode::Validation,
    );
    assert_eq!(get(ports, &system_issue.key).await.status, Status::Todo);
    assert_eq!(events(ports, system_issue.id).await.len(), 1);

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn move_checks_the_edge_graph_before_actor_authority() {
    let fixture = Fixture::new("uc_issues_move_precedence").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let backlog = create(ports, issue_input("TAC", "Backlog")).await;
    assert_code(
        move_to(ports, &backlog.key, "done", Some("system"), None).await,
        ErrorCode::IllegalTransition,
    );
    assert_code(
        move_to(ports, &backlog.key, "todo", Some("system"), None).await,
        ErrorCode::ForbiddenTransition,
    );

    let todo = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Todo")
        },
    )
    .await;
    assert_code(
        move_to(ports, &todo.key, "done", Some("human"), None).await,
        ErrorCode::IllegalTransition,
    );

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spec_moves_use_the_three_status_graph_and_are_human_only() {
    let fixture = Fixture::new("uc_issues_spec_move").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    agent(ports, "worker").await;

    let spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Spec")
        },
    )
    .await;
    assert_code(
        move_to(ports, &spec.key, "backlog", Some("human"), None).await,
        ErrorCode::IllegalTransition,
    );
    assert_code(
        move_to(ports, &spec.key, "done", Some("human"), None).await,
        ErrorCode::IllegalTransition,
    );
    let started = move_to(ports, &spec.key, "in_progress", Some("human"), None)
        .await
        .expect("start spec");
    assert_eq!(started.status, Status::InProgress);
    assert_eq!(
        started.allowed_transitions,
        vec![Status::Todo, Status::Done]
    );
    assert_code(
        move_to(ports, &spec.key, "in_review", Some("human"), None).await,
        ErrorCode::IllegalTransition,
    );
    move_to(ports, &spec.key, "todo", Some("human"), None)
        .await
        .expect("release spec");
    move_to(ports, &spec.key, "in_progress", Some("human"), None)
        .await
        .expect("restart spec");
    let done = move_to(ports, &spec.key, "done", Some("human"), None)
        .await
        .expect("finish spec");
    assert_eq!(done.status, Status::Done);
    assert_eq!(done.allowed_transitions, vec![Status::Todo]);

    let blocked_spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Agent-forbidden spec")
        },
    )
    .await;
    for (actor, agent_name) in [("agent", Some("worker")), ("git", None)] {
        assert_code(
            move_to(
                ports,
                &blocked_spec.key,
                "in_progress",
                Some(actor),
                agent_name,
            )
            .await,
            ErrorCode::ForbiddenTransition,
        );
    }
    let stored = get(ports, &blocked_spec.key).await;
    assert_eq!(stored.status, Status::Todo);
    assert_eq!(stored.claimed_by, None);
    assert_eq!(events(ports, blocked_spec.id).await.len(), 1);

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spec_done_guard_names_unfinished_children_and_sealed_parents_block_reopen() {
    let fixture = Fixture::new("uc_issues_spec_guard").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Parent spec")
        },
    )
    .await;
    move_to(ports, &spec.key, "in_progress", Some("human"), None)
        .await
        .expect("start spec");
    let child = create(
        ports,
        CreateIssueInput {
            parent: Some(spec.key.clone()),
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Child")
        },
    )
    .await;

    let message = assert_code(
        move_to(ports, &spec.key, "done", Some("human"), None).await,
        ErrorCode::IllegalTransition,
    );
    assert!(message.contains(&child.key), "{message}");

    for to in ["in_progress", "in_review", "done"] {
        move_to(ports, &child.key, to, Some("human"), None)
            .await
            .expect("finish child");
    }
    move_to(ports, &spec.key, "done", Some("human"), None)
        .await
        .expect("finish spec");

    let late_message = assert_code(
        create_issue(
            ports.as_ref(),
            CreateIssueInput {
                parent: Some(spec.key.clone()),
                ..issue_input("TAC", "Late child")
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert!(late_message.contains(&spec.key), "{late_message}");

    let reopen_message = assert_code(
        move_to(ports, &child.key, "todo", Some("human"), None).await,
        ErrorCode::IllegalTransition,
    );
    assert!(reopen_message.contains(&spec.key), "{reopen_message}");

    let regular = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Regular parent")
        },
    )
    .await;
    for to in ["in_progress", "in_review", "done"] {
        move_to(ports, &regular.key, to, Some("human"), None)
            .await
            .expect("finish regular");
    }
    let regular_child = create(
        ports,
        CreateIssueInput {
            parent: Some(regular.key.clone()),
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Regular child")
        },
    )
    .await;
    for to in ["in_progress", "in_review", "done"] {
        move_to(ports, &regular_child.key, to, Some("human"), None)
            .await
            .expect("finish regular child");
    }
    let reopened = move_to(ports, &regular_child.key, "todo", Some("human"), None)
        .await
        .expect("reopen regular child");
    assert_eq!(reopened.status, Status::Todo);

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Comments
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comments_trim_bodies_keep_insertion_order_and_enforce_ownership() {
    let fixture = Fixture::new("uc_issues_comments").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    agent(ports, "agent-1").await;
    agent(ports, "agent-2").await;

    let issue = create(ports, issue_input("TAC", "Comment target")).await;
    let human = comment_on_issue(
        ports.as_ref(),
        CommentInput {
            key: issue.key.clone(),
            body: "  first from human  ".to_owned(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("human comment");
    assert_eq!(human.kind, EventKind::Comment);
    assert_eq!(human.actor_type, ActorType::Human);
    assert_eq!(human.body.as_deref(), Some("first from human"));
    assert_eq!(human.from_status, None);
    assert_eq!(human.to_status, None);
    assert_iso(&human.created_at);

    let agent_comment = comment_on_issue(
        ports.as_ref(),
        CommentInput {
            key: issue.key.clone(),
            body: "second from agent".to_owned(),
            actor: Some("agent".to_owned()),
            agent: Some("agent-1".to_owned()),
        },
    )
    .await
    .expect("agent comment");
    assert_eq!(agent_comment.actor_type, ActorType::Agent);

    let human_again = comment_on_issue(
        ports.as_ref(),
        CommentInput {
            key: "TAC-0001".to_owned(),
            body: "third from human".to_owned(),
            actor: Some("human".to_owned()),
            agent: None,
        },
    )
    .await
    .expect("padded comment");
    assert_eq!(human_again.body.as_deref(), Some("third from human"));

    let all = events(ports, issue.id).await;
    assert_eq!(
        kinds(&all),
        vec![
            EventKind::Created,
            EventKind::Comment,
            EventKind::Comment,
            EventKind::Comment,
        ]
    );
    let pairs: Vec<(ActorType, Option<&str>)> = all
        .iter()
        .skip(1)
        .map(|event| (event.actor_type, event.body.as_deref()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (ActorType::Human, Some("first from human")),
            (ActorType::Agent, Some("second from agent")),
            (ActorType::Human, Some("third from human")),
        ]
    );
    let ids: Vec<i64> = all.iter().map(|event| event.id).collect();
    let mut ascending = ids.clone();
    ascending.sort();
    assert_eq!(ids, ascending);

    for body in ["", "   ", "\t\n "] {
        assert_code(
            comment_on_issue(
                ports.as_ref(),
                CommentInput {
                    key: issue.key.clone(),
                    body: body.to_owned(),
                    actor: None,
                    agent: None,
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }
    assert_eq!(events(ports, issue.id).await.len(), 4);

    assert_code(
        comment_on_issue(
            ports.as_ref(),
            CommentInput {
                key: "TAC-99".to_owned(),
                body: "missing".to_owned(),
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        comment_on_issue(
            ports.as_ref(),
            CommentInput {
                key: "tac-1".to_owned(),
                body: "malformed".to_owned(),
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        comment_on_issue(
            ports.as_ref(),
            CommentInput {
                key: issue.key.clone(),
                body: "wrong actor".to_owned(),
                actor: Some("robot".to_owned()),
                agent: None,
            },
        )
        .await,
        ErrorCode::Validation,
    );

    let claimed = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Claimed comment target")
        },
    )
    .await;
    move_to(
        ports,
        &claimed.key,
        "in_progress",
        Some("agent"),
        Some("agent-1"),
    )
    .await
    .expect("claim");
    let before = events(ports, claimed.id).await.len();
    assert_code(
        comment_on_issue(
            ports.as_ref(),
            CommentInput {
                key: claimed.key.clone(),
                body: "not mine".to_owned(),
                actor: Some("agent".to_owned()),
                agent: Some("agent-2".to_owned()),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );
    assert_eq!(events(ports, claimed.id).await.len(), before);

    let owner = comment_on_issue(
        ports.as_ref(),
        CommentInput {
            key: claimed.key.clone(),
            body: "  owner note  ".to_owned(),
            actor: Some("agent".to_owned()),
            agent: Some("agent-1".to_owned()),
        },
    )
    .await
    .expect("owner comment");
    assert_eq!(owner.actor_type, ActorType::Agent);
    assert_eq!(owner.body.as_deref(), Some("owner note"));
    let human_note = comment_on_issue(
        ports.as_ref(),
        CommentInput {
            key: claimed.key.clone(),
            body: "human note".to_owned(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("human comment on claim");
    assert_eq!(human_note.actor_type, ActorType::Human);

    assert_code(
        comment_on_issue(
            ports.as_ref(),
            CommentInput {
                key: claimed.key.clone(),
                body: "no identity".to_owned(),
                actor: Some("agent".to_owned()),
                agent: None,
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        comment_on_issue(
            ports.as_ref(),
            CommentInput {
                key: claimed.key.clone(),
                body: "ghost".to_owned(),
                actor: Some("agent".to_owned()),
                agent: Some("ghost".to_owned()),
            },
        )
        .await,
        ErrorCode::NotFound,
    );

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Labels
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn labels_trim_dedupe_sort_and_append_one_event_per_replacement() {
    let fixture = Fixture::new("uc_issues_labels").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Labelled")
        },
    )
    .await;

    let first = set_issue_labels(
        ports.as_ref(),
        SetIssueLabelsInput {
            key: issue.key.clone(),
            labels: vec!["beta".to_owned(), "alpha".to_owned()],
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("first labels");
    assert_eq!(first.labels, vec!["alpha", "beta"]);
    let first_events = events(ports, issue.id).await;
    assert_eq!(
        kinds(&first_events),
        vec![EventKind::Created, EventKind::Labels]
    );
    assert_eq!(
        first_events[1].body.as_deref(),
        Some("{\"labels\":[\"alpha\",\"beta\"]}")
    );
    assert_eq!(first_events[1].actor_type, ActorType::Human);

    let second = set_issue_labels(
        ports.as_ref(),
        SetIssueLabelsInput {
            key: issue.key.clone(),
            labels: vec![
                "  ui  ".to_owned(),
                "bug".to_owned(),
                "ui".to_owned(),
                " bug ".to_owned(),
            ],
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("second labels");
    assert_eq!(second.labels, vec!["bug", "ui"]);
    let second_events = events(ports, issue.id).await;
    let label_events: Vec<_> = second_events
        .iter()
        .filter(|event| event.kind == EventKind::Labels)
        .collect();
    assert_eq!(label_events.len(), 2);
    assert_eq!(
        label_events[1].body.as_deref(),
        Some("{\"labels\":[\"bug\",\"ui\"]}")
    );
    assert_eq!(get(ports, &issue.key).await.labels, vec!["bug", "ui"]);

    let cleared = set_issue_labels(
        ports.as_ref(),
        SetIssueLabelsInput {
            key: issue.key.clone(),
            labels: Vec::new(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("clear labels");
    assert!(cleared.labels.is_empty());
    let cleared_events = events(ports, issue.id).await;
    let label_events: Vec<_> = cleared_events
        .iter()
        .filter(|event| event.kind == EventKind::Labels)
        .collect();
    assert_eq!(label_events.len(), 3);
    assert_eq!(label_events[2].body.as_deref(), Some("{\"labels\":[]}"));
    assert_eq!(label_events[2].actor_type, ActorType::Human);
    assert_eq!(label_events[2].from_status, None);
    assert_eq!(label_events[2].to_status, None);

    for labels in [
        vec!["   ".to_owned()],
        vec![String::new()],
        vec!["x".repeat(51)],
    ] {
        assert_code(
            set_issue_labels(
                ports.as_ref(),
                SetIssueLabelsInput {
                    key: issue.key.clone(),
                    labels,
                    actor: None,
                    agent: None,
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }
    assert_eq!(
        events(ports, issue.id)
            .await
            .iter()
            .filter(|event| event.kind == EventKind::Labels)
            .count(),
        3
    );

    let maximum = "x".repeat(50);
    let accepted = set_issue_labels(
        ports.as_ref(),
        SetIssueLabelsInput {
            key: issue.key.clone(),
            labels: vec![maximum.clone()],
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("maximum label");
    assert_eq!(accepted.labels, vec![maximum]);

    assert_code(
        set_issue_labels(
            ports.as_ref(),
            SetIssueLabelsInput {
                key: issue.key.clone(),
                labels: vec!["ui".to_owned()],
                actor: Some("agent".to_owned()),
                agent: Some("alpha".to_owned()),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );
    assert_code(
        set_issue_labels(
            ports.as_ref(),
            SetIssueLabelsInput {
                key: "TAC-99".to_owned(),
                labels: vec!["ui".to_owned()],
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::NotFound,
    );

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Relations
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relations_are_idempotent_support_cross_project_and_record_agent_bodies() {
    let fixture = Fixture::new("uc_issues_relations").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OTH").await;
    agent(ports, "alpha").await;

    let blocker = create(ports, issue_input("TAC", "Blocker")).await;
    let blocked = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Blocked")
        },
    )
    .await;

    let result = add_relation(
        ports.as_ref(),
        AddRelationInput {
            blocked: blocked.key.clone(),
            blocking: blocker.key.clone(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("add relation");
    assert_eq!(result.key, blocked.key);
    assert_eq!(result.relations.blocks, Vec::<String>::new());
    assert_eq!(result.relations.blocked_by, vec![blocker.key.clone()]);
    let blocker_read = get(ports, &blocker.key).await;
    assert_eq!(blocker_read.relations.blocks, vec![blocked.key.clone()]);
    assert!(blocker_read.relations.blocked_by.is_empty());

    let relation_events = events(ports, blocked.id).await;
    let relations: Vec<_> = relation_events
        .iter()
        .filter(|event| event.kind == EventKind::Relation)
        .collect();
    assert_eq!(relations.len(), 1);
    assert_eq!(relations[0].actor_type, ActorType::Human);
    assert_eq!(relations[0].from_status, None);
    assert_eq!(relations[0].to_status, None);
    assert_eq!(
        relations[0].body.as_deref(),
        Some("{\"blocking\":\"TAC-1\",\"blocked\":\"TAC-2\"}")
    );
    assert!(
        events(ports, blocker.id)
            .await
            .iter()
            .all(|event| event.kind != EventKind::Relation)
    );

    add_relation(
        ports.as_ref(),
        AddRelationInput {
            blocked: blocked.key.clone(),
            blocking: blocker.key.clone(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("duplicate relation");
    assert_eq!(
        events(ports, blocked.id)
            .await
            .iter()
            .filter(|event| event.kind == EventKind::Relation)
            .count(),
        1
    );

    assert_code(
        add_relation(
            ports.as_ref(),
            AddRelationInput {
                blocked: blocker.key.clone(),
                blocking: blocker.key.clone(),
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::Validation,
    );
    assert_code(
        add_relation(
            ports.as_ref(),
            AddRelationInput {
                blocked: "TAC-99".to_owned(),
                blocking: blocker.key.clone(),
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        add_relation(
            ports.as_ref(),
            AddRelationInput {
                blocked: blocked.key.clone(),
                blocking: "TAC-99".to_owned(),
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    for actor in ["git", "system"] {
        assert_code(
            add_relation(
                ports.as_ref(),
                AddRelationInput {
                    blocked: blocked.key.clone(),
                    blocking: blocker.key.clone(),
                    actor: Some(actor.to_owned()),
                    agent: None,
                },
            )
            .await,
            ErrorCode::ForbiddenTransition,
        );
    }
    for agent_name in [None, Some("  ".to_owned())] {
        assert_code(
            add_relation(
                ports.as_ref(),
                AddRelationInput {
                    blocked: blocked.key.clone(),
                    blocking: blocker.key.clone(),
                    actor: Some("agent".to_owned()),
                    agent: agent_name,
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }

    let removed = remove_relation(
        ports.as_ref(),
        RemoveRelationInput {
            blocked: blocked.key.clone(),
            blocking: blocker.key.clone(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("remove relation");
    assert!(removed.relations.blocks.is_empty());
    assert!(removed.relations.blocked_by.is_empty());
    assert!(get(ports, &blocker.key).await.relations.blocks.is_empty());
    let removal = events(ports, blocked.id)
        .await
        .into_iter()
        .rfind(|event| event.kind == EventKind::Relation)
        .expect("removal event");
    assert_eq!(
        removal.body.as_deref(),
        Some("{\"blocking\":\"TAC-1\",\"blocked\":\"TAC-2\",\"removed\":true}")
    );

    remove_relation(
        ports.as_ref(),
        RemoveRelationInput {
            blocked: blocked.key.clone(),
            blocking: blocker.key.clone(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("idempotent removal");
    assert_eq!(
        events(ports, blocked.id)
            .await
            .iter()
            .filter(|event| event.kind == EventKind::Relation)
            .count(),
        2
    );

    add_relation(
        ports.as_ref(),
        AddRelationInput {
            blocked: blocked.key.clone(),
            blocking: blocker.key.clone(),
            actor: Some("agent".to_owned()),
            agent: Some("alpha".to_owned()),
        },
    )
    .await
    .expect("agent relation");
    let agent_relation = events(ports, blocked.id)
        .await
        .into_iter()
        .rfind(|event| event.kind == EventKind::Relation)
        .expect("agent relation event");
    assert_eq!(agent_relation.actor_type, ActorType::Agent);
    assert_eq!(
        agent_relation.body.as_deref(),
        Some("{\"blocking\":\"TAC-1\",\"blocked\":\"TAC-2\",\"agent\":\"alpha\"}")
    );

    let other_blocker = create(ports, issue_input("OTH", "Cross-project blocker")).await;
    let cross_blocked = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Cross-project blocked")
        },
    )
    .await;
    add_relation(
        ports.as_ref(),
        AddRelationInput {
            blocked: cross_blocked.key.clone(),
            blocking: other_blocker.key.clone(),
            actor: Some("agent".to_owned()),
            agent: Some("alpha".to_owned()),
        },
    )
    .await
    .expect("cross-project relation");
    assert_eq!(
        get(ports, &cross_blocked.key).await.relations.blocked_by,
        vec![other_blocker.key.clone()]
    );
    assert_eq!(
        get(ports, &other_blocker.key).await.relations.blocks,
        vec![cross_blocked.key.clone()]
    );
    remove_relation(
        ports.as_ref(),
        RemoveRelationInput {
            blocked: cross_blocked.key.clone(),
            blocking: other_blocker.key.clone(),
            actor: Some("agent".to_owned()),
            agent: Some("alpha".to_owned()),
        },
    )
    .await
    .expect("remove cross-project relation");
    assert!(
        get(ports, &cross_blocked.key)
            .await
            .relations
            .blocked_by
            .is_empty()
    );

    let body = body_value(&agent_relation);
    assert_eq!(body["blocking"], json!("TAC-1"));
    assert_eq!(body["blocked"], json!("TAC-2"));
    assert_eq!(body["agent"], json!("alpha"));

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Blocking
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn block_and_unblock_enforce_claims_status_and_append_events() {
    let fixture = Fixture::new("uc_issues_blocking").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    agent(ports, "alpha").await;
    agent(ports, "beta").await;

    let issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Queue issue")
        },
    )
    .await;
    claim(ports, Some("TAC"), "alpha").await.expect("claim");

    let blocked = block_issue(
        ports.as_ref(),
        BlockIssueInput {
            key: issue.key.clone(),
            agent: "alpha".to_owned(),
            reason: "  needs design review\t".to_owned(),
        },
    )
    .await
    .expect("block");
    assert_eq!(blocked.status, Status::Todo);
    assert_eq!(blocked.claimed_by, None);
    assert_eq!(
        blocked.blocked_reason.as_deref(),
        Some("needs design review")
    );

    let blocked_events = events(ports, issue.id).await;
    assert_eq!(
        kinds(&blocked_events),
        vec![EventKind::Created, EventKind::Claim, EventKind::Blocked]
    );
    let blocked_event = &blocked_events[2];
    assert_eq!(blocked_event.actor_type, ActorType::Agent);
    assert_eq!(blocked_event.from_status, Some(Status::InProgress));
    assert_eq!(blocked_event.to_status, Some(Status::Todo));
    assert_eq!(blocked_event.body.as_deref(), Some("needs design review"));

    let unblocked = unblock_issue(
        ports.as_ref(),
        UnblockIssueInput {
            key: issue.key.clone(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("unblock");
    assert!(unblocked.blocked_reason.is_none());
    let unblocked_events = events(ports, issue.id).await;
    assert_eq!(
        kinds(&unblocked_events),
        vec![
            EventKind::Created,
            EventKind::Claim,
            EventKind::Blocked,
            EventKind::Unblocked,
        ]
    );
    let unblocked_event = &unblocked_events[3];
    assert_eq!(unblocked_event.actor_type, ActorType::Human);
    assert_eq!(unblocked_event.from_status, None);
    assert_eq!(unblocked_event.to_status, None);
    assert_eq!(unblocked_event.body, None);

    let foreign = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Foreign claim")
        },
    )
    .await;
    set_status_raw(ports, foreign.id, Status::InProgress, Some("alpha")).await;
    assert_code(
        block_issue(
            ports.as_ref(),
            BlockIssueInput {
                key: foreign.key.clone(),
                agent: "beta".to_owned(),
                reason: "not mine".to_owned(),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );
    set_status_raw(ports, foreign.id, Status::Todo, None).await;

    let unclaimed = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Unclaimed")
        },
    )
    .await;
    assert_code(
        block_issue(
            ports.as_ref(),
            BlockIssueInput {
                key: unclaimed.key.clone(),
                agent: "beta".to_owned(),
                reason: "not claimed".to_owned(),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );

    let reviewing = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Reviewing")
        },
    )
    .await;
    set_status_raw(ports, reviewing.id, Status::InProgress, Some("alpha")).await;
    submit_for_review(
        ports.as_ref(),
        SubmitForReviewInput {
            key: reviewing.key.clone(),
            agent: "alpha".to_owned(),
            summary: "ready for review".to_owned(),
        },
    )
    .await
    .expect("submit review");
    assert_code(
        block_issue(
            ports.as_ref(),
            BlockIssueInput {
                key: reviewing.key.clone(),
                agent: "alpha".to_owned(),
                reason: "needs another look".to_owned(),
            },
        )
        .await,
        ErrorCode::IllegalTransition,
    );
    let reviewing_now = get(ports, &reviewing.key).await;
    assert_eq!(reviewing_now.status, Status::InReview);
    assert!(reviewing_now.blocked_reason.is_none());
    set_status_raw(ports, reviewing.id, Status::Todo, None).await;

    assert_code(
        unblock_issue(
            ports.as_ref(),
            UnblockIssueInput {
                key: issue.key.clone(),
                actor: Some("agent".to_owned()),
                agent: Some("alpha".to_owned()),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );

    let never_blocked = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Never blocked")
        },
    )
    .await;
    assert_code(
        unblock_issue(
            ports.as_ref(),
            UnblockIssueInput {
                key: never_blocked.key.clone(),
                actor: None,
                agent: None,
            },
        )
        .await,
        ErrorCode::Validation,
    );

    let reason_issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Reason validation")
        },
    )
    .await;
    set_status_raw(ports, reason_issue.id, Status::InProgress, Some("alpha")).await;
    for reason in [
        String::new(),
        "   ".to_owned(),
        "\t\n".to_owned(),
        "a".repeat(2001),
    ] {
        assert_code(
            block_issue(
                ports.as_ref(),
                BlockIssueInput {
                    key: reason_issue.key.clone(),
                    agent: "alpha".to_owned(),
                    reason,
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }

    fixture.finish().await;
}

// ---------------------------------------------------------------------------
// Ready queue and claims
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ready_queue_orders_and_excludes_blocked_gated_archived_and_spec_issues() {
    let fixture = Fixture::new("uc_issues_ready").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OPS").await;

    let low = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(3),
            ..issue_input("TAC", "Low")
        },
    )
    .await;
    let first_high = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(1),
            ..issue_input("TAC", "First high")
        },
    )
    .await;
    let second_high = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(1),
            ..issue_input("TAC", "Second high")
        },
    )
    .await;
    let medium = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(2),
            ..issue_input("TAC", "Medium")
        },
    )
    .await;
    let _backlog = create(ports, issue_input("TAC", "Backlog")).await;
    let in_progress = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(1),
            ..issue_input("TAC", "In progress")
        },
    )
    .await;
    set_status_raw(ports, in_progress.id, Status::InProgress, None).await;
    let blocked = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(1),
            ..issue_input("TAC", "Blocked")
        },
    )
    .await;
    mark_blocked_raw(&fixture.db, blocked.id, "waiting on design").await;
    let gated = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(3),
            ..issue_input("TAC", "Gated")
        },
    )
    .await;
    let blocker = create(ports, issue_input("TAC", "Blocker")).await;
    add_relation(
        ports.as_ref(),
        AddRelationInput {
            blocked: gated.key.clone(),
            blocking: blocker.key.clone(),
            actor: None,
            agent: None,
        },
    )
    .await
    .expect("gate");
    let operations = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(3),
            ..issue_input("OPS", "Archived probe")
        },
    )
    .await;
    archive(ports, "OPS", true).await;
    let _spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Ready spec")
        },
    )
    .await;

    let mut ready = ready_keys(ports, None).await;
    assert_eq!(
        ready,
        vec![
            first_high.key.clone(),
            second_high.key.clone(),
            medium.key.clone(),
            low.key.clone(),
        ]
    );

    archive(ports, "OPS", false).await;
    ready = ready_keys(ports, None).await;
    assert_eq!(
        ready,
        vec![
            first_high.key.clone(),
            second_high.key.clone(),
            medium.key.clone(),
            operations.key.clone(),
            low.key.clone(),
        ]
    );

    for to in ["todo", "in_progress", "in_review", "done"] {
        move_to(ports, &blocker.key, to, Some("human"), None)
            .await
            .expect("finish blocker");
    }
    ready = ready_keys(ports, None).await;
    assert_eq!(
        ready,
        vec![
            first_high.key.clone(),
            second_high.key.clone(),
            medium.key.clone(),
            operations.key.clone(),
            low.key.clone(),
            gated.key.clone(),
        ]
    );

    fixture.finish().await;
}

async fn ready_keys(ports: &Arc<PgPorts>, project_key: Option<&str>) -> Vec<String> {
    let store = ports.reader();
    curved_application::use_cases::queue::list_ready(
        store.as_ref(),
        &curved_application::use_cases::queue::ListReadyOptions {
            project: project_key.map(str::to_owned),
        },
        None,
        None,
    )
    .await
    .expect("list ready")
    .ready
    .into_iter()
    .map(|issue| issue.key)
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claim_submit_and_release_cover_queue_ownership_and_busy_fences() {
    let fixture = Fixture::new("uc_issues_queue").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    project(ports, "OPS").await;
    project(ports, "ZZZ").await;
    agent(ports, "alpha").await;
    agent(ports, "beta").await;

    let _low = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(3),
            ..issue_input("TAC", "Low")
        },
    )
    .await;
    let target = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(1),
            ..issue_input("TAC", "Target")
        },
    )
    .await;
    let _medium = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(2),
            ..issue_input("TAC", "Medium")
        },
    )
    .await;

    assert_code(
        claim(ports, Some("ZZZ"), "alpha").await,
        ErrorCode::NoReadyIssue,
    );

    let claimed = claim(ports, Some("TAC"), "alpha").await.expect("claim");
    assert_eq!(claimed.key, target.key);
    assert_eq!(claimed.status, Status::InProgress);
    assert_eq!(claimed.claimed_by.as_deref(), Some("alpha"));
    assert_eq!(claimed.priority.get(), 1);
    assert_eq!(
        claimed.allowed_transitions,
        vec![Status::Todo, Status::InReview]
    );
    let claim_events = events(ports, target.id).await;
    assert_eq!(
        kinds(&claim_events),
        vec![EventKind::Created, EventKind::Claim]
    );
    assert_eq!(claim_events[1].issue_id, target.id);
    assert_eq!(claim_events[1].actor_type, ActorType::Agent);
    assert_eq!(claim_events[1].from_status, Some(Status::Todo));
    assert_eq!(claim_events[1].to_status, Some(Status::InProgress));
    assert_eq!(claim_events[1].body, None);

    let busy_message = assert_code(
        claim(ports, Some("TAC"), "alpha").await,
        ErrorCode::AgentBusy,
    );
    assert!(busy_message.contains(&target.key), "{busy_message}");

    let operations = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("OPS", "Operations")
        },
    )
    .await;
    let operations_claimed = claim(ports, Some("OPS"), "alpha")
        .await
        .expect("claim other project");
    assert_eq!(operations_claimed.key, operations.key);
    let mut active = active_claim_keys(ports, "alpha").await;
    active.sort();
    let mut expected = vec![target.key.clone(), operations.key.clone()];
    expected.sort();
    assert_eq!(active, expected);

    let reviewed = submit_for_review(
        ports.as_ref(),
        SubmitForReviewInput {
            key: target.key.clone(),
            agent: "alpha".to_owned(),
            summary: "  ready for review  ".to_owned(),
        },
    )
    .await
    .expect("submit review");
    assert_eq!(reviewed.status, Status::InReview);
    assert_eq!(reviewed.claimed_by.as_deref(), Some("alpha"));
    let review = events(ports, target.id)
        .await
        .into_iter()
        .find(|event| event.kind == EventKind::ReviewSubmitted)
        .expect("review event");
    assert_eq!(review.actor_type, ActorType::Agent);
    assert_eq!(review.from_status, Some(Status::InProgress));
    assert_eq!(review.to_status, Some(Status::InReview));
    assert_eq!(review.body.as_deref(), Some("ready for review"));

    let busy_message = assert_code(
        claim(ports, Some("TAC"), "alpha").await,
        ErrorCode::AgentBusy,
    );
    assert!(busy_message.contains(&target.key), "{busy_message}");

    let released = release_claim(
        ports.as_ref(),
        ReleaseClaimInput {
            key: operations.key.clone(),
            agent: "alpha".to_owned(),
        },
    )
    .await
    .expect("release other project");
    assert_eq!(released.status, Status::Todo);
    assert_eq!(released.claimed_by, None);
    let release = events(ports, operations.id)
        .await
        .into_iter()
        .find(|event| event.kind == EventKind::Release)
        .expect("release event");
    assert_eq!(release.actor_type, ActorType::Agent);
    assert_eq!(release.from_status, Some(Status::InProgress));
    assert_eq!(release.to_status, Some(Status::Todo));
    assert_eq!(release.body, None);

    assert_code(
        release_claim(
            ports.as_ref(),
            ReleaseClaimInput {
                key: target.key.clone(),
                agent: "alpha".to_owned(),
            },
        )
        .await,
        ErrorCode::IllegalTransition,
    );
    assert_code(
        submit_for_review(
            ports.as_ref(),
            SubmitForReviewInput {
                key: target.key.clone(),
                agent: "beta".to_owned(),
                summary: "not mine".to_owned(),
            },
        )
        .await,
        ErrorCode::ForbiddenTransition,
    );
    for summary in ["", "   ", "\t\n "] {
        assert_code(
            submit_for_review(
                ports.as_ref(),
                SubmitForReviewInput {
                    key: target.key.clone(),
                    agent: "alpha".to_owned(),
                    summary: summary.to_owned(),
                },
            )
            .await,
            ErrorCode::Validation,
        );
    }
    assert_code(
        submit_for_review(
            ports.as_ref(),
            SubmitForReviewInput {
                key: "TAC-99".to_owned(),
                agent: "alpha".to_owned(),
                summary: "missing".to_owned(),
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        submit_for_review(
            ports.as_ref(),
            SubmitForReviewInput {
                key: target.key.clone(),
                agent: "alpha".to_owned(),
                summary: "second review".to_owned(),
            },
        )
        .await,
        ErrorCode::IllegalTransition,
    );
    assert_eq!(
        count_events(&fixture.db, target.id, "review_submitted").await,
        1
    );

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_claims_by_one_agent_in_one_project_settle_one_success_and_one_agent_busy() {
    let fixture = Fixture::new("uc_issues_claim_same_agent").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;
    agent(ports, "alpha").await;

    create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(1),
            ..issue_input("TAC", "First")
        },
    )
    .await;
    create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            priority: Some(2),
            ..issue_input("TAC", "Second")
        },
    )
    .await;

    let options = ClaimNextOptions {
        project: Some("TAC".to_owned()),
    };
    let (first, second) = tokio::join!(
        claim_next(ports.as_ref(), &options, "alpha"),
        claim_next(ports.as_ref(), &options, "alpha"),
    );

    let (winner, loser) = match (first, second) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        (Ok(first), Ok(second)) => panic!("two winners: {} and {}", first.key, second.key),
        (Err(first), Err(second)) => panic!("no winner: {first} / {second}"),
    };
    assert_eq!(winner.status, Status::InProgress);
    assert_eq!(winner.claimed_by.as_deref(), Some("alpha"));
    let message = service_error(&loser)
        .expect("service error")
        .message
        .clone();
    assert_eq!(service_error(&loser).unwrap().code, ErrorCode::AgentBusy);
    assert!(message.contains(&winner.key), "{message}");
    assert_eq!(
        active_claim_keys(ports, "alpha").await,
        vec![winner.key.clone()]
    );
    assert_eq!(
        count_claim_events_all(&fixture.db).await,
        1,
        "exactly one claim event"
    );

    fixture.finish().await;
}

async fn count_claim_events_all(db: &TestDb) -> i64 {
    let mut connection = db.connect().await.expect("connect");
    let count = sqlx::query_scalar("select count(*) from issue_events where kind = 'claim'")
        .fetch_one(&mut connection)
        .await
        .expect("count claim events");
    connection.close().await.expect("close");
    count
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fifty_concurrent_agent_races_produce_one_winner_and_one_claim_event_each() {
    let fixture = Fixture::new("uc_issues_claim_race").await;
    let ports = &fixture.ports;
    agent(ports, "alpha").await;
    agent(ports, "beta").await;

    for run in 0..50 {
        let project_key = format!("R{run:02}");
        project(ports, &project_key).await;
        let contested = create(
            ports,
            CreateIssueInput {
                status: Some("todo".to_owned()),
                ..issue_input(&project_key, "Contested")
            },
        )
        .await;

        let first_options = ClaimNextOptions {
            project: Some(project_key.clone()),
        };
        let second_options = ClaimNextOptions {
            project: Some(project_key.clone()),
        };
        let (first, second) = tokio::join!(
            claim_next(ports.as_ref(), &first_options, "alpha"),
            claim_next(ports.as_ref(), &second_options, "beta"),
        );

        let (winner, loser, winner_agent) = match (first, second) {
            (Ok(winner), Err(loser)) => (winner, loser, "alpha"),
            (Err(loser), Ok(winner)) => (winner, loser, "beta"),
            (Ok(first), Ok(second)) => {
                panic!(
                    "run {run} produced two winners: {} and {}",
                    first.key, second.key
                )
            }
            (Err(first), Err(second)) => {
                panic!("run {run} produced no winner: {first} / {second}")
            }
        };
        assert_eq!(winner.key, contested.key);
        assert_eq!(winner.status, Status::InProgress);
        assert_eq!(winner.claimed_by.as_deref(), Some(winner_agent));

        let loser = service_error(&loser).expect("loser service error");
        assert_eq!(loser.code, ErrorCode::NoReadyIssue);
        assert_eq!(
            count_events(&fixture.db, contested.id, "claim").await,
            1,
            "run {run} must record exactly one claim"
        );
        let stored = get(ports, &contested.key).await;
        assert_eq!(stored.claimed_by.as_deref(), Some(winner_agent));
        assert_eq!(stored.status, Status::InProgress);
    }

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_moves_settle_one_success_and_one_illegal_transition() {
    let fixture = Fixture::new("uc_issues_concurrent_move").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let issue = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Contested move")
        },
    )
    .await;

    let first = MoveIssueInput {
        key: issue.key.clone(),
        to: "in_progress".to_owned(),
        actor: Some("human".to_owned()),
        agent: None,
        body: None,
    };
    let second = first.clone();
    let (left, right) = tokio::join!(
        move_issue(ports.as_ref(), first),
        move_issue(ports.as_ref(), second),
    );

    let (winner, loser) = match (left, right) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        (Ok(first), Ok(second)) => panic!("two successful moves: {} and {}", first.key, second.key),
        (Err(first), Err(second)) => panic!("both moves failed: {first} / {second}"),
    };
    assert_eq!(winner.status, Status::InProgress);
    let loser = service_error(&loser).expect("loser service error");
    assert_eq!(loser.code, ErrorCode::IllegalTransition);

    let current = get(ports, &issue.key).await;
    assert_eq!(current.status, Status::InProgress);
    assert_eq!(current.claimed_by, None);
    let move_events = events(ports, issue.id).await;
    assert_eq!(
        kinds(&move_events),
        vec![EventKind::Created, EventKind::Status]
    );
    assert_eq!(move_events[1].from_status, Some(Status::Todo));
    assert_eq!(move_events[1].to_status, Some(Status::InProgress));

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_opposite_reparents_settle_one_success_and_one_descendant_validation() {
    let fixture = Fixture::new("uc_issues_reparent_cycle").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let a = create(ports, issue_input("TAC", "A")).await;
    let b = create(ports, issue_input("TAC", "B")).await;

    let (left, right) = tokio::join!(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some(b.key.clone())),
                ..update_input(&a.key)
            },
        ),
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some(a.key.clone())),
                ..update_input(&b.key)
            },
        ),
    );

    let (_winner, loser) = match (left, right) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        (Ok(first), Ok(second)) => {
            panic!("two successful reparents: {} and {}", first.key, second.key)
        }
        (Err(first), Err(second)) => panic!("both reparents failed: {first} / {second}"),
    };
    let loser = service_error(&loser).expect("loser service error");
    assert_eq!(loser.code, ErrorCode::Validation);
    assert!(
        loser.message.contains("is a descendant"),
        "{}",
        loser.message
    );

    let a_now = get(ports, &a.key).await;
    let b_now = get(ports, &b.key).await;
    assert!(
        a_now.parent_id.is_some() ^ b_now.parent_id.is_some(),
        "exactly one parent edge must remain"
    );
    assert_eq!(events(ports, a.id).await.len(), 1);
    assert_eq!(events(ports, b.id).await.len(), 1);

    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_reparent_under_spec_and_spec_completion_never_both_succeed() {
    let fixture = Fixture::new("uc_issues_reparent_spec_race").await;
    let ports = &fixture.ports;
    project(ports, "TAC").await;

    let spec = create(
        ports,
        CreateIssueInput {
            spec: true,
            ..issue_input("TAC", "Spec")
        },
    )
    .await;
    move_to(ports, &spec.key, "in_progress", Some("human"), None)
        .await
        .expect("start spec");
    let child = create(
        ports,
        CreateIssueInput {
            status: Some("todo".to_owned()),
            ..issue_input("TAC", "Child")
        },
    )
    .await;

    let (left, right) = tokio::join!(
        update_issue(
            ports.as_ref(),
            UpdateIssueInput {
                parent: Some(Some(spec.key.clone())),
                ..update_input(&child.key)
            },
        ),
        move_to(ports, &spec.key, "done", Some("human"), None),
    );

    let (winner, loser) = match (left, right) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        (Ok(first), Ok(second)) => {
            panic!(
                "reparent and spec completion both succeeded: {} and {}",
                first.key, second.key
            )
        }
        (Err(first), Err(second)) => panic!("both failed: {first} / {second}"),
    };

    if winner.key == child.key {
        assert_eq!(winner.parent_id, Some(spec.id));
        let loser = service_error(&loser).expect("loser service error");
        assert_eq!(loser.code, ErrorCode::IllegalTransition);
        let spec_now = get(ports, &spec.key).await;
        assert_eq!(spec_now.status, Status::InProgress);
        assert_eq!(get(ports, &child.key).await.parent_id, Some(spec.id));
    } else {
        assert_eq!(winner.key, spec.key);
        assert_eq!(winner.status, Status::Done);
        let loser = service_error(&loser).expect("loser service error");
        assert_eq!(loser.code, ErrorCode::Validation);
        assert!(
            loser.message.contains("while it is done"),
            "{}",
            loser.message
        );
        assert!(get(ports, &child.key).await.parent_id.is_none());
    }

    fixture.finish().await;
}
