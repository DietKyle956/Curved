//! Issue use cases. Ported from `src/application/issues.ts`.

use curved_domain::{
    ActorType, DEFAULT_PRIORITY, DEFAULT_STATUS, ErrorCode, EventKind, Issue, IssueEvent, IssueRef,
    ResolvedContext, ServiceError, Status, empty_meta, is_legal_transition, is_sealed_spec,
    js_trim, may_move, next_claimed_by, parse_issue_key, resolve_context, unfinished_children,
    validate_actor, validate_feature_number, validate_priority, validate_project_key,
    validate_status, validate_title,
};

use crate::error::{AppError, AppResult, PortError};
use crate::ports::{
    AppendIssueEventInput, CreateIssueRecordInput, ListIssuesFilter, LockedIssueRecord, Ports,
    Store, UpdateIssueFeatureInput, UpdateIssueFieldsInput, UpdateIssueParentInput,
    UpdateIssueSpecInput, UpdateIssueStatusInput,
};
use crate::read_model::{hydrate_issue, to_issue};
use crate::use_cases::map_port;
use crate::use_cases::queue::{active_claim_keys, busy_message};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateIssueInput {
    pub project: String,
    pub title: String,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub status: Option<String>,
    pub parent: Option<String>,
    /// Creates a planning spec, which is human-only and always starts in todo.
    pub spec: bool,
    /// Feature number inside the same project, when the caller relates one.
    pub feature: Option<i64>,
    pub actor: Option<String>,
}

pub async fn create_issue(ports: &dyn Ports, input: CreateIssueInput) -> AppResult<Issue> {
    let project = validate_project_key(&input.project)?;
    let title = validate_title(&input.title)?;
    let description = input.description.clone().unwrap_or_default();
    let priority = validate_priority(
        input
            .priority
            .unwrap_or_else(|| i64::from(DEFAULT_PRIORITY.get())),
    )?;
    let actor = validate_actor(input.actor.as_deref().unwrap_or("human"))?;
    let spec = input.spec;
    let feature_number = match input.feature {
        None => None,
        Some(raw) => Some(feature_reference(raw)?),
    };

    let status: Status = if spec {
        if actor != ActorType::Human {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::ForbiddenTransition,
                format!("actor \"{}\" may not create a spec issue", actor.as_str()),
            )));
        }
        let requested = match input.status.as_deref() {
            None => Status::Todo,
            Some(raw) => validate_status(raw)?,
        };
        if requested != Status::Todo {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::Validation,
                format!(
                    "a spec issue must start in \"todo\", not \"{}\"",
                    requested.as_str()
                ),
            )));
        }
        Status::Todo
    } else {
        match input.status.as_deref() {
            None => DEFAULT_STATUS,
            Some(raw) => validate_status(raw)?,
        }
    };

    let tx = ports.begin().await.map_err(map_port)?;
    let result: AppResult<Issue> = async {
        // Keep the hierarchy lock ahead of the parent row lock so create and
        // reparent/spec moves share one project-then-issue lock order.
        if input.parent.is_some() {
            tx.issues()
                .lock_project_hierarchy(&project)
                .await
                .map_err(map_port)?;
        }
        let mut parent_id: Option<i32> = None;
        if let Some(raw_parent) = input.parent.as_deref() {
            let parent_key = parse_issue_key(raw_parent)?.key;
            let parent = tx
                .issues()
                .find_by_key(&parent_key)
                .await
                .map_err(map_port)?;
            let Some(parent) = parent else {
                return Err(AppError::Service(ServiceError::new(
                    ErrorCode::NotFound,
                    format!("parent issue \"{parent_key}\" not found"),
                )));
            };
            if parent.project_key != project {
                let target = tx
                    .projects()
                    .find_by_key(&project)
                    .await
                    .map_err(map_port)?;
                if target.is_none() {
                    return Err(AppError::Service(ServiceError::new(
                        ErrorCode::NotFound,
                        format!("project \"{project}\" not found"),
                    )));
                }
                return Err(AppError::Service(ServiceError::new(
                    ErrorCode::Validation,
                    format!(
                        "parent issue \"{parent_key}\" is in project \"{}\", not \"{project}\"",
                        parent.project_key
                    ),
                )));
            }
            // Lock the parent before the insert so a concurrent spec-to-done
            // move and a new child serialize instead of interleaving.
            let locked_parent = tx
                .issues()
                .lock_by_key(&parent_key)
                .await
                .map_err(map_port)?;
            if let Some(locked_parent) = locked_parent
                && is_sealed_spec(locked_parent.is_spec, locked_parent.status)
            {
                return Err(AppError::Service(ServiceError::new(
                    ErrorCode::Validation,
                    format!("cannot add a child to spec \"{parent_key}\" while it is done"),
                )));
            }
            parent_id = Some(parent.id);
        }

        let mut feature_id: Option<i32> = None;
        if let Some(number) = feature_number {
            let found = tx
                .features()
                .find_by_number(&project, number)
                .await
                .map_err(map_port)?;
            let Some(found) = found else {
                return Err(feature_not_found(number, &project));
            };
            feature_id = Some(found.id);
        }

        let created = tx
            .issues()
            .create(CreateIssueRecordInput {
                project_key: project.clone(),
                title: title.clone(),
                description: description.clone(),
                status,
                priority,
                parent_id,
                is_spec: spec,
                feature_id,
            })
            .await
            .map_err(map_port)?;
        let Some(created) = created else {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("project \"{project}\" not found"),
            )));
        };

        let issue = to_issue(
            &created,
            &ResolvedContext { actor, agent: None },
            &empty_meta(),
        );
        tx.events()
            .append(AppendIssueEventInput {
                issue_id: issue.id,
                kind: EventKind::Created,
                actor_type: actor,
                from_status: None,
                to_status: Some(issue.status),
                body: None,
            })
            .await
            .map_err(map_port)?;
        Ok(issue)
    }
    .await;
    match result {
        Ok(value) => {
            tx.commit().await.map_err(map_port)?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListIssuesOptions {
    pub project: Option<String>,
    pub status: Option<String>,
    pub feature: Option<String>,
}

pub async fn list_issues(
    store: &dyn Store,
    filter: Option<ListIssuesOptions>,
    actor: Option<&str>,
    agent: Option<&str>,
) -> AppResult<Vec<Issue>> {
    let resolved = resolve_context(actor, agent)?;
    let project = match filter.as_ref().and_then(|filter| filter.project.as_deref()) {
        Some(raw) => Some(validate_project_key(raw)?),
        None => None,
    };
    let status = match filter.as_ref().and_then(|filter| filter.status.as_deref()) {
        Some(raw) => Some(validate_status(raw)?),
        None => None,
    };
    let feature = match filter.as_ref().and_then(|filter| filter.feature.as_deref()) {
        Some(raw) => {
            let Some(project_key) = project.as_deref() else {
                return Err(AppError::Service(ServiceError::new(
                    ErrorCode::Validation,
                    "feature filter requires project",
                )));
            };
            let number = feature_filter(raw)?;
            let found = store
                .features()
                .find_by_number(project_key, number)
                .await
                .map_err(map_port)?;
            if found.is_none() {
                return Err(feature_not_found(number, project_key));
            }
            Some(number)
        }
        None => None,
    };

    let rows = store
        .issues()
        .list(ListIssuesFilter {
            project: project.clone(),
            status,
            feature,
        })
        .await
        .map_err(map_port)?;
    if !rows.is_empty() {
        let ids: Vec<i32> = rows.iter().map(|row| row.id).collect();
        let meta = store.meta().load_for_ids(&ids).await.map_err(map_port)?;
        return Ok(rows
            .iter()
            .map(|row| {
                let meta = meta.get(&row.id).cloned().unwrap_or_else(empty_meta);
                to_issue(row, &resolved, &meta)
            })
            .collect());
    }
    // An empty list may mean an unknown project rather than an empty one.
    if let Some(project) = project.as_deref() {
        let existing = store
            .projects()
            .find_by_key(project)
            .await
            .map_err(map_port)?;
        if existing.is_none() {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("project \"{project}\" not found"),
            )));
        }
    }
    Ok(Vec::new())
}

/// Validates an issue's feature reference: positive and small enough for the
/// `integer` column. The message always echoes the caller's value.
fn feature_reference(raw: i64) -> AppResult<i32> {
    let validated = validate_feature_number(raw)?;
    i32::try_from(validated).map_err(|_| {
        AppError::Service(ServiceError::new(
            ErrorCode::Validation,
            format!("feature number must be a positive integer, got \"{raw}\""),
        ))
    })
}

/// Parses the raw `feature` list filter. Any failure reports the raw text.
fn feature_filter(raw: &str) -> AppResult<i32> {
    let invalid = || {
        AppError::Service(ServiceError::new(
            ErrorCode::Validation,
            format!("feature number must be a positive integer, got \"{raw}\""),
        ))
    };
    let parsed: i64 = raw.parse().map_err(|_| invalid())?;
    let validated = validate_feature_number(parsed).map_err(|_| invalid())?;
    i32::try_from(validated).map_err(|_| invalid())
}

fn feature_not_found(number: i32, project: &str) -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::NotFound,
        format!("feature F{number} not found in project \"{project}\""),
    ))
}

struct StatusTransitionInput {
    to: Status,
    actor: ActorType,
    agent: Option<String>,
    body: Option<String>,
    /// The issue-kind graph to consult: the pre-mark kind for spec normalization.
    is_spec: bool,
}

/// Validates a transition against the edge graph and the actor/claim policy.
/// Pure: reads only the locked record and the input.
fn assert_status_transition(
    locked: &LockedIssueRecord,
    input: &StatusTransitionInput,
) -> Result<(), ServiceError> {
    let from = locked.status;
    if !is_legal_transition(from, input.to, input.is_spec) {
        return Err(ServiceError::new(
            ErrorCode::IllegalTransition,
            format!(
                "issue \"{}\" cannot move from \"{}\" to \"{}\"",
                locked.key,
                from.as_str(),
                input.to.as_str()
            ),
        ));
    }
    if !may_move(
        input.actor,
        input.agent.as_deref(),
        from,
        input.to,
        locked.claimed_by.as_deref(),
        input.is_spec,
    ) {
        let who = match input.agent.as_deref() {
            None => input.actor.as_str().to_owned(),
            Some(agent) => format!("{} \"{agent}\"", input.actor.as_str()),
        };
        return Err(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "{who} may not move issue \"{}\" from \"{}\" to \"{}\"",
                locked.key,
                from.as_str(),
                input.to.as_str()
            ),
        ));
    }
    Ok(())
}

enum WriteError {
    Service(ServiceError),
    ClaimConflict,
    Port(PortError),
}

impl WriteError {
    fn into_app(self) -> AppError {
        match self {
            WriteError::Service(error) => AppError::Service(error),
            WriteError::ClaimConflict => map_port(PortError::ActiveClaimConflict),
            WriteError::Port(error) => map_port(error),
        }
    }
}

/// The single writer for `status`-kind transitions in the issue use cases (the
/// normal move and spec marking): re-validates the transition, moves the claim,
/// and records the `status` event. Other use cases in `queue.ts` record their own
/// event kinds. Callers reload the issue afterwards.
async fn write_status_transition(
    store: &dyn Store,
    locked: &LockedIssueRecord,
    input: &StatusTransitionInput,
) -> Result<(), WriteError> {
    let from = locked.status;
    assert_status_transition(locked, input).map_err(WriteError::Service)?;
    let claimed_by = next_claimed_by(
        input.actor,
        input.agent.as_deref(),
        input.to,
        locked.claimed_by.as_deref(),
    );
    store
        .issues()
        .update_status(UpdateIssueStatusInput {
            id: locked.id,
            status: input.to,
            claimed_by,
        })
        .await
        .map_err(|error| match error {
            PortError::ActiveClaimConflict => WriteError::ClaimConflict,
            other => WriteError::Port(other),
        })?;
    store
        .events()
        .append(AppendIssueEventInput {
            issue_id: locked.id,
            kind: EventKind::Status,
            actor_type: input.actor,
            from_status: Some(from),
            to_status: Some(input.to),
            body: input.body.clone(),
        })
        .await
        .map_err(WriteError::Port)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateIssueInput {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    /// Marks (true) or unmarks (false) the issue as a spec; humans only.
    pub spec: Option<bool>,
    /// `None` leaves the link alone, `Some(None)` clears it,
    /// `Some(Some(n))` sets feature F<n>.
    pub feature: Option<Option<i64>>,
    /// `None` leaves the parent alone, `Some(None)` clears it,
    /// `Some(Some(key))` sets the canonical parent key.
    pub parent: Option<Option<String>>,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

/// Edits an issue's mutable fields. Field edits are not status history, so no
/// event is appended; marking or unmarking a spec appends one `spec` event.
/// Only humans may edit.
pub async fn update_issue(ports: &dyn Ports, input: UpdateIssueInput) -> AppResult<Issue> {
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if context.actor != ActorType::Human {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not edit issue \"{}\"",
                context.actor.as_str(),
                input.key
            ),
        )));
    }
    if input.title.is_none()
        && input.description.is_none()
        && input.priority.is_none()
        && input.spec.is_none()
        && input.feature.is_none()
        && input.parent.is_none()
    {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::Validation,
            "at least one of title, description, priority, spec, feature, or parent is required",
        )));
    }

    let title = match input.title.as_deref() {
        None => None,
        Some(raw) => Some(validate_title(raw)?),
    };
    let description = input.description.clone();
    let priority = match input.priority {
        None => None,
        Some(raw) => Some(validate_priority(raw)?),
    };
    let feature = match input.feature {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => Some(Some(feature_reference(raw)?)),
    };
    let parent = match input.parent {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => Some(Some(parse_issue_key(&raw)?.key)),
    };
    let key = parse_issue_key(&input.key)?.key;

    let tx = ports.begin().await.map_err(map_port)?;
    let result: AppResult<Issue> = async {
        // Hierarchy mutations and spec completion/reopening serialize on the
        // project row before any issue row lock, so a concurrent reparent
        // cannot form a cycle or slip under a spec that is becoming sealed.
        if parent.is_some() || input.spec.is_some() {
            let existing = tx.issues().find_by_key(&key).await.map_err(map_port)?;
            let Some(existing) = existing else {
                return Err(AppError::Service(ServiceError::new(
                    ErrorCode::NotFound,
                    format!("issue \"{key}\" not found"),
                )));
            };
            tx.issues()
                .lock_project_hierarchy(&existing.project_key)
                .await
                .map_err(map_port)?;
        }
        let locked = tx.issues().lock_by_key(&key).await.map_err(map_port)?;
        let Some(locked) = locked else {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("issue \"{key}\" not found"),
            )));
        };

        let parent_update: Option<Option<i32>> = match parent.as_ref() {
            None => None,
            Some(None) => {
                if locked.parent_id.is_none() {
                    None
                } else {
                    Some(None)
                }
            }
            Some(Some(parent_key)) => {
                if parent_key == &key {
                    return Err(AppError::Service(ServiceError::new(
                        ErrorCode::Validation,
                        format!("issue \"{key}\" cannot be its own parent"),
                    )));
                }
                let found = tx
                    .issues()
                    .find_by_key(parent_key)
                    .await
                    .map_err(map_port)?;
                let Some(found) = found else {
                    return Err(AppError::Service(ServiceError::new(
                        ErrorCode::NotFound,
                        format!("parent issue \"{parent_key}\" not found"),
                    )));
                };
                if found.project_key != locked.project_key {
                    return Err(AppError::Service(ServiceError::new(
                        ErrorCode::Validation,
                        format!(
                            "parent issue \"{parent_key}\" is in project \"{}\", not \"{}\"",
                            found.project_key, locked.project_key
                        ),
                    )));
                }
                if locked.parent_id == Some(found.id) {
                    // Repeating the current parent is a no-op, even when that
                    // parent is now a done spec.
                    None
                } else {
                    let descendant = tx
                        .issues()
                        .is_in_subtree(locked.id, found.id)
                        .await
                        .map_err(map_port)?;
                    if descendant {
                        return Err(AppError::Service(ServiceError::new(
                            ErrorCode::Validation,
                            format!(
                                "parent issue \"{parent_key}\" is a descendant of issue \"{key}\""
                            ),
                        )));
                    }
                    if is_sealed_spec(found.is_spec, found.status) {
                        return Err(AppError::Service(ServiceError::new(
                            ErrorCode::Validation,
                            format!("cannot add a child to spec \"{parent_key}\" while it is done"),
                        )));
                    }
                    Some(Some(found.id))
                }
            }
        };

        if input.spec == Some(true) && !locked.is_spec {
            if locked.status == Status::InReview {
                return Err(AppError::Service(ServiceError::new(
                    ErrorCode::Validation,
                    format!(
                        "issue \"{key}\" cannot become a spec from \"in_review\"; move it first"
                    ),
                )));
            }
            tx.issues()
                .update_spec(UpdateIssueSpecInput {
                    id: locked.id,
                    is_spec: true,
                })
                .await
                .map_err(map_port)?;
            tx.events()
                .append(AppendIssueEventInput {
                    issue_id: locked.id,
                    kind: EventKind::Spec,
                    actor_type: ActorType::Human,
                    from_status: None,
                    to_status: None,
                    body: Some("marked as spec".to_owned()),
                })
                .await
                .map_err(map_port)?;
            if locked.status == Status::Backlog {
                // Pass the pre-mark kind (non-spec): this backlog-to-todo
                // normalization is a regular legal edge even though the row is
                // already a spec now.
                write_status_transition(
                    tx.as_ref(),
                    &locked,
                    &StatusTransitionInput {
                        to: Status::Todo,
                        actor: ActorType::Human,
                        agent: None,
                        body: None,
                        is_spec: locked.is_spec,
                    },
                )
                .await
                .map_err(WriteError::into_app)?;
            }
        } else if input.spec == Some(false) && locked.is_spec {
            tx.issues()
                .update_spec(UpdateIssueSpecInput {
                    id: locked.id,
                    is_spec: false,
                })
                .await
                .map_err(map_port)?;
            tx.events()
                .append(AppendIssueEventInput {
                    issue_id: locked.id,
                    kind: EventKind::Spec,
                    actor_type: ActorType::Human,
                    from_status: None,
                    to_status: None,
                    body: Some("unmarked".to_owned()),
                })
                .await
                .map_err(map_port)?;
        }

        if let Some(request) = feature {
            let (target_feature_id, body) = match request {
                None => (None, "unlinked".to_owned()),
                Some(number) => {
                    let found = tx
                        .features()
                        .find_by_number(&locked.project_key, number)
                        .await
                        .map_err(map_port)?;
                    let Some(found) = found else {
                        return Err(feature_not_found(number, &locked.project_key));
                    };
                    (Some(found.id), format!("linked to F{number}"))
                }
            };
            if target_feature_id != locked.feature_id {
                tx.issues()
                    .update_feature(UpdateIssueFeatureInput {
                        id: locked.id,
                        feature_id: target_feature_id,
                    })
                    .await
                    .map_err(map_port)?;
                tx.events()
                    .append(AppendIssueEventInput {
                        issue_id: locked.id,
                        kind: EventKind::Feature,
                        actor_type: ActorType::Human,
                        from_status: None,
                        to_status: None,
                        body: Some(body),
                    })
                    .await
                    .map_err(map_port)?;
            }
        }

        if let Some(parent_id) = parent_update {
            tx.issues()
                .update_parent(UpdateIssueParentInput {
                    id: locked.id,
                    parent_id,
                })
                .await
                .map_err(map_port)?;
        }

        let updated = tx
            .issues()
            .update_fields(UpdateIssueFieldsInput {
                key: key.clone(),
                title,
                description,
                priority,
            })
            .await
            .map_err(map_port)?;
        let Some(updated) = updated else {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("issue \"{key}\" not found"),
            )));
        };
        hydrate_issue(
            tx.as_ref(),
            updated.id,
            &ResolvedContext {
                actor: ActorType::Human,
                agent: None,
            },
        )
        .await
    }
    .await;
    match result {
        Ok(value) => {
            tx.commit().await.map_err(map_port)?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}

pub async fn get_issue(
    store: &dyn Store,
    key: &str,
    actor: Option<&str>,
    agent: Option<&str>,
) -> AppResult<Issue> {
    let resolved = resolve_context(actor, agent)?;
    let canonical = parse_issue_key(key)?.key;
    let record = store
        .issues()
        .find_by_key(&canonical)
        .await
        .map_err(map_port)?;
    let Some(record) = record else {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::NotFound,
            format!("issue \"{canonical}\" not found"),
        )));
    };
    let meta = store
        .meta()
        .load_for_ids(&[record.id])
        .await
        .map_err(map_port)?
        .remove(&record.id)
        .unwrap_or_else(empty_meta);
    Ok(to_issue(&record, &resolved, &meta))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueTimeline {
    pub issue: Issue,
    pub events: Vec<IssueEvent>,
    pub children: Vec<IssueRef>,
}

pub async fn get_issue_timeline(
    store: &dyn Store,
    key: &str,
    actor: Option<&str>,
    agent: Option<&str>,
) -> AppResult<IssueTimeline> {
    let issue = get_issue(store, key, actor, agent).await?;
    let events = store.events().list(issue.id).await.map_err(map_port)?;
    let children = store
        .issues()
        .list_children(issue.id)
        .await
        .map_err(map_port)?;
    Ok(IssueTimeline {
        issue,
        events,
        children,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveIssueInput {
    pub key: String,
    pub to: String,
    pub actor: Option<String>,
    pub agent: Option<String>,
    pub body: Option<String>,
}

enum MoveError {
    Service(ServiceError),
    App(AppError),
    ClaimConflict,
}

impl MoveError {
    fn from_port(error: PortError) -> Self {
        MoveError::App(map_port(error))
    }
}

impl From<WriteError> for MoveError {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Service(error) => MoveError::Service(error),
            WriteError::ClaimConflict => MoveError::ClaimConflict,
            WriteError::Port(error) => MoveError::App(map_port(error)),
        }
    }
}

pub async fn move_issue(ports: &dyn Ports, input: MoveIssueInput) -> AppResult<Issue> {
    let key = parse_issue_key(&input.key)?.key;
    let to = validate_status(&input.to)?;
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    let actor = context.actor;
    let agent = context.agent;
    let mut claim_agent: Option<String> = None;
    if actor == ActorType::Agent {
        let Some(agent_name) = agent.as_deref() else {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::Validation,
                "actor \"agent\" requires an agent identity",
            )));
        };
        claim_agent = Some(agent_name.to_owned());
        let trimmed = js_trim(agent_name);
        let found = ports
            .reader()
            .agents()
            .find_by_name(trimmed)
            .await
            .map_err(map_port)?;
        if found.is_none() {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("agent \"{trimmed}\" not found"),
            )));
        }
    }
    let body = js_trim(input.body.as_deref().unwrap_or("")).to_owned();

    let mut claim_project_key: Option<String> = None;

    let tx = ports.begin().await.map_err(map_port)?;
    let result: Result<Issue, MoveError> = async {
        if let Some(claim_agent) = claim_agent.as_deref()
            && to == Status::InProgress
        {
            tx.agents()
                .acquire_claim_lock(claim_agent)
                .await
                .map_err(MoveError::from_port)?;
        }
        // Read the child's parent before locking so a reopen takes the parent
        // lock first; the spec done guard takes the same order.
        let pre = tx.issues().find_by_key(&key).await.map_err(MoveError::from_port)?;
        let Some(pre) = pre else {
            return Err(MoveError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("issue \"{key}\" not found"),
            )));
        };
        // Spec completion and reopening serialize with reparenting on the
        // project hierarchy lock before any issue row lock.
        if to == Status::Done || to == Status::Todo {
            tx.issues()
                .lock_project_hierarchy(&pre.project_key)
                .await
                .map_err(MoveError::from_port)?;
        }
        let mut parent_locked: Option<LockedIssueRecord> = None;
        let mut parent_key: Option<String> = None;
        if to == Status::Todo
            && let Some(parent_id) = pre.parent_id
        {
            let parent = tx
                .issues()
                .find_by_id(parent_id)
                .await
                .map_err(MoveError::from_port)?;
            if let Some(parent) = parent {
                parent_key = Some(parent.key.clone());
                parent_locked = tx
                    .issues()
                    .lock_by_key(&parent.key)
                    .await
                    .map_err(MoveError::from_port)?;
            }
        }

        let locked = tx.issues().lock_by_key(&key).await.map_err(MoveError::from_port)?;
        let Some(locked) = locked else {
            return Err(MoveError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("issue \"{key}\" not found"),
            )));
        };
        claim_project_key = Some(locked.project_key.clone());

        if locked.is_spec && actor != ActorType::Human {
            let who = match agent.as_deref() {
                None => actor.as_str().to_owned(),
                Some(agent) => format!("{} \"{agent}\"", actor.as_str()),
            };
            return Err(MoveError::Service(ServiceError::new(
                ErrorCode::ForbiddenTransition,
                format!("{who} may not move spec issue \"{key}\""),
            )));
        }
        let transition = StatusTransitionInput {
            to,
            actor,
            agent: agent.clone(),
            body: if body.is_empty() { None } else { Some(body.clone()) },
            is_spec: locked.is_spec,
        };
        // Validation runs before the claim fence so a busy agent still gets the
        // edge/authority error first, matching the pre-refactor order.
        assert_status_transition(&locked, &transition).map_err(MoveError::Service)?;
        if let Some(claim_agent) = claim_agent.as_deref()
            && to == Status::InProgress
        {
            let held = tx
                .issues()
                .find_active_claims(claim_agent)
                .await
                .map_err(MoveError::from_port)?;
            let keys = active_claim_keys(&held, Some(&locked.project_key));
            if !keys.is_empty() {
                return Err(MoveError::Service(ServiceError::new(
                    ErrorCode::AgentBusy,
                    busy_message(claim_agent, &keys),
                )));
            }
        }

        if locked.is_spec && to == Status::Done {
            let children = tx
                .issues()
                .list_children(locked.id)
                .await
                .map_err(MoveError::from_port)?;
            let unfinished = unfinished_children(&children);
            if !unfinished.is_empty() {
                return Err(MoveError::Service(ServiceError::new(
                    ErrorCode::IllegalTransition,
                    format!(
                        "spec issue \"{key}\" cannot move to \"done\" while child issues {} are not done",
                        unfinished.join(", ")
                    ),
                )));
            }
        }
        if locked.status == Status::Done
            && to == Status::Todo
            && let (Some(parent_key), Some(parent_locked)) = (&parent_key, &parent_locked)
            && is_sealed_spec(parent_locked.is_spec, parent_locked.status)
        {
            return Err(MoveError::Service(ServiceError::new(
                ErrorCode::IllegalTransition,
                format!(
                    "issue \"{key}\" cannot reopen while its parent spec \"{parent_key}\" is done"
                ),
            )));
        }

        write_status_transition(tx.as_ref(), &locked, &transition)
            .await
            .map_err(MoveError::from)?;

        hydrate_issue(
            tx.as_ref(),
            locked.id,
            &ResolvedContext {
                actor,
                agent: agent.clone(),
            },
        )
        .await
        .map_err(MoveError::App)
    }
    .await;

    let outcome = match result {
        Ok(issue) => {
            tx.commit().await.map_err(map_port)?;
            return Ok(issue);
        }
        Err(error) => {
            tx.rollback().await;
            error
        }
    };

    match outcome {
        MoveError::Service(error) => Err(AppError::Service(error)),
        MoveError::App(error) => Err(error),
        MoveError::ClaimConflict => {
            let Some(claim_agent) = claim_agent.as_deref() else {
                return Err(map_port(PortError::ActiveClaimConflict));
            };
            let Some(project_key) = claim_project_key.as_deref() else {
                // The target row was never locked, so no project scope exists;
                // surface the invariant violation instead of widening to every
                // claim.
                return Err(map_port(PortError::ActiveClaimConflict));
            };
            let held = ports
                .reader()
                .issues()
                .find_active_claims(claim_agent)
                .await
                .map_err(map_port)?;
            let keys = active_claim_keys(&held, Some(project_key));
            if keys.is_empty() {
                return Err(map_port(PortError::ActiveClaimConflict));
            }
            Err(AppError::Service(ServiceError::new(
                ErrorCode::AgentBusy,
                busy_message(claim_agent, &keys),
            )))
        }
    }
}
