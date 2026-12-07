//! Claim-queue use cases. Ported from `src/application/queue.ts`.

use curved_domain::{
    ActorType, ErrorCode, EventKind, Issue, ResolvedContext, ServiceError, Status, empty_meta,
    js_trim, parse_issue_key, resolve_context, validate_project_key, validate_review_summary,
};

use crate::error::{AppError, AppResult, PortError};
use crate::ports::{
    ActiveClaim, AppendIssueEventInput, ListReadyFilter, LockClaimCandidateInput, Ports, Store,
    UpdateIssueStatusInput,
};
use crate::read_model::{hydrate_issue, to_issue};
use crate::use_cases::agents::ensure_agent_exists;
use crate::use_cases::map_port;

#[derive(Debug, Clone, Default)]
pub struct ReadyQueue {
    pub ready: Vec<Issue>,
    /// The reading agent's active issue keys, one per occupied project; empty
    /// when the agent is idle or the reader is not an agent.
    pub busy: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ListReadyOptions {
    pub project: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ClaimNextOptions {
    pub project: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SubmitForReviewInput {
    pub key: String,
    pub agent: String,
    pub summary: String,
}

#[derive(Debug, Clone, Default)]
pub struct ReleaseClaimInput {
    pub key: String,
    pub agent: String,
}

/// The `agent_busy` message for a set of active claims already in project-key
/// then issue-number order.
pub fn busy_message(agent: &str, keys: &[String]) -> String {
    match keys {
        [] => format!("agent \"{agent}\" already holds an active issue"),
        [key] => format!("agent \"{agent}\" already holds issue \"{key}\""),
        _ => {
            let quoted = keys
                .iter()
                .map(|key| format!("\"{key}\""))
                .collect::<Vec<_>>()
                .join(", ");
            format!("agent \"{agent}\" already holds issues {quoted}")
        }
    }
}

/// The keys of a set of active claims in the given project, preserving the
/// claims' order. A `None` project means every project.
pub fn active_claim_keys(claims: &[ActiveClaim], project: Option<&str>) -> Vec<String> {
    claims
        .iter()
        .filter(|claim| project.is_none_or(|project| claim.project_key == project))
        .map(|claim| claim.key.clone())
        .collect()
}

/// Resolves the optional project filter: absent means every project, present
/// must name an existing project.
async fn resolve_project_filter(store: &dyn Store, raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let project = validate_project_key(raw)?;
    if store
        .projects()
        .find_by_key(&project)
        .await
        .map_err(map_port)?
        .is_none()
    {
        return Err(ServiceError::new(
            ErrorCode::NotFound,
            format!("project \"{project}\" not found"),
        )
        .into());
    }
    Ok(Some(project))
}

fn agent_busy_error(agent: &str, keys: &[String]) -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::AgentBusy,
        busy_message(agent, keys),
    ))
}

fn no_ready_issue(agent: &str) -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::NoReadyIssue,
        format!("no ready issue is available for agent \"{agent}\""),
    ))
}

/// The ready backlog together with the reading agent's active claims in scope,
/// so a worker can tell it is already busy before it tries to claim again.
pub async fn list_ready(
    store: &dyn Store,
    options: &ListReadyOptions,
    actor: Option<&str>,
    agent: Option<&str>,
) -> AppResult<ReadyQueue> {
    let resolved = resolve_context(actor, agent)?;
    let project = resolve_project_filter(store, options.project.as_deref()).await?;

    let rows = store
        .issues()
        .list_ready(ListReadyFilter {
            project: project.clone(),
        })
        .await
        .map_err(map_port)?;
    let ids = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let meta = store.meta().load_for_ids(&ids).await.map_err(map_port)?;

    let mut busy = Vec::new();
    if resolved.actor == ActorType::Agent
        && let Some(agent_name) = resolved.agent.as_deref()
    {
        let claims = store
            .issues()
            .find_active_claims(agent_name)
            .await
            .map_err(map_port)?;
        busy = active_claim_keys(&claims, project.as_deref());
    }

    let fallback = empty_meta();
    Ok(ReadyQueue {
        ready: rows
            .iter()
            .map(|row| to_issue(row, &resolved, meta.get(&row.id).unwrap_or(&fallback)))
            .collect(),
        busy,
    })
}

/// Claims the highest-priority ready issue for an agent. Claims by the same
/// agent serialize on an advisory lock, and different agents compete through
/// `skip locked` so they never pile up behind one row. An agent may hold one
/// active issue per project, so projects it already occupies are skipped.
pub async fn claim_next(
    ports: &dyn Ports,
    options: &ClaimNextOptions,
    agent: &str,
) -> AppResult<Issue> {
    let agent_name = js_trim(agent).to_owned();
    let reader = ports.reader();
    ensure_agent_exists(reader.as_ref(), &agent_name).await?;
    let project = resolve_project_filter(reader.as_ref(), options.project.as_deref()).await?;

    if let Some(project_key) = project.as_deref() {
        let held = reader
            .issues()
            .find_active_claims(&agent_name)
            .await
            .map_err(map_port)?;
        let keys = active_claim_keys(&held, Some(project_key));
        if !keys.is_empty() {
            return Err(agent_busy_error(&agent_name, &keys));
        }
    }

    let tx = ports.begin().await.map_err(map_port)?;
    let mut candidate_project_key: Option<String> = None;
    let result = async {
        tx.agents()
            .acquire_claim_lock(&agent_name)
            .await
            .map_err(map_port)?;

        let candidate = tx
            .issues()
            .lock_claim_candidate(LockClaimCandidateInput {
                project: project.clone(),
                agent: agent_name.clone(),
            })
            .await
            .map_err(map_port)?;
        let Some(candidate) = candidate else {
            let rows = tx
                .issues()
                .list_ready(ListReadyFilter {
                    project: project.clone(),
                })
                .await
                .map_err(map_port)?;
            if rows.is_empty() {
                return Err(no_ready_issue(&agent_name).into());
            }
            let held = tx
                .issues()
                .find_active_claims(&agent_name)
                .await
                .map_err(map_port)?;
            let keys = active_claim_keys(&held, project.as_deref());
            if keys.is_empty() {
                return Err(no_ready_issue(&agent_name).into());
            }
            return Err(agent_busy_error(&agent_name, &keys).into());
        };
        candidate_project_key = Some(candidate.project_key.clone());

        match tx
            .issues()
            .update_status(UpdateIssueStatusInput {
                id: candidate.id,
                status: Status::InProgress,
                claimed_by: Some(agent_name.clone()),
            })
            .await
        {
            Ok(()) => {}
            Err(PortError::ActiveClaimConflict) => return Err(ClaimTransactionError::Conflict),
            Err(error) => return Err(ClaimTransactionError::App(map_port(error))),
        }
        tx.events()
            .append(AppendIssueEventInput {
                issue_id: candidate.id,
                kind: EventKind::Claim,
                actor_type: ActorType::Agent,
                from_status: Some(Status::Todo),
                to_status: Some(Status::InProgress),
                body: None,
            })
            .await
            .map_err(|error| ClaimTransactionError::App(map_port(error)))?;

        let context = ResolvedContext {
            actor: ActorType::Agent,
            agent: Some(agent_name.clone()),
        };
        hydrate_issue(tx.as_ref(), candidate.id, &context)
            .await
            .map_err(ClaimTransactionError::App)
    }
    .await;

    match result {
        Ok(issue) => {
            tx.commit().await.map_err(map_port)?;
            Ok(issue)
        }
        Err(ClaimTransactionError::App(error)) => {
            tx.rollback().await;
            Err(error)
        }
        Err(ClaimTransactionError::Conflict) => {
            tx.rollback().await;
            let Some(candidate_project_key) = candidate_project_key else {
                // The candidate lock was never reached, so this conflict cannot
                // name a project; surface the invariant violation instead of
                // guessing.
                return Err(map_port(PortError::ActiveClaimConflict));
            };
            let held = reader
                .issues()
                .find_active_claims(&agent_name)
                .await
                .map_err(map_port)?;
            let keys = active_claim_keys(&held, Some(candidate_project_key.as_str()));
            if keys.is_empty() {
                return Err(map_port(PortError::ActiveClaimConflict));
            }
            Err(agent_busy_error(&agent_name, &keys))
        }
    }
}

/// Submits an agent's claimed issue for review. Ownership is checked here
/// explicitly because this is not a generic status move.
pub async fn submit_for_review(ports: &dyn Ports, input: SubmitForReviewInput) -> AppResult<Issue> {
    let agent = js_trim(&input.agent).to_owned();
    let reader = ports.reader();
    ensure_agent_exists(reader.as_ref(), &agent).await?;
    let summary = validate_review_summary(&input.summary)?;
    let key = parse_issue_key(&input.key)?.key;

    let tx = ports.begin().await.map_err(map_port)?;
    let result = async {
        let locked = tx.issues().lock_by_key(&key).await.map_err(map_port)?;
        let Some(locked) = locked else {
            return Err(ServiceError::new(
                ErrorCode::NotFound,
                format!("issue \"{key}\" not found"),
            )
            .into());
        };
        if locked.claimed_by.as_deref() != Some(agent.as_str()) {
            let claimed = locked.claimed_by.as_deref().unwrap_or("null");
            return Err(ServiceError::new(
                ErrorCode::ForbiddenTransition,
                format!(
                    "agent \"{agent}\" may not review issue \"{key}\" claimed by \"{claimed}\""
                ),
            )
            .into());
        }
        if locked.status != Status::InProgress {
            return Err(ServiceError::new(
                ErrorCode::IllegalTransition,
                format!(
                    "issue \"{key}\" cannot be submitted for review from \"{}\"",
                    locked.status
                ),
            )
            .into());
        }

        tx.issues()
            .update_status(UpdateIssueStatusInput {
                id: locked.id,
                status: Status::InReview,
                claimed_by: Some(agent.clone()),
            })
            .await
            .map_err(map_port)?;
        tx.events()
            .append(AppendIssueEventInput {
                issue_id: locked.id,
                kind: EventKind::ReviewSubmitted,
                actor_type: ActorType::Agent,
                from_status: Some(Status::InProgress),
                to_status: Some(Status::InReview),
                body: Some(summary),
            })
            .await
            .map_err(map_port)?;

        let context = ResolvedContext {
            actor: ActorType::Agent,
            agent: Some(agent.clone()),
        };
        hydrate_issue(tx.as_ref(), locked.id, &context).await
    }
    .await;
    match result {
        Ok(issue) => {
            tx.commit().await.map_err(map_port)?;
            Ok(issue)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}

/// Returns an agent's claimed issue to the ready backlog. Ownership is checked
/// here explicitly because this is not a generic status move.
pub async fn release_claim(ports: &dyn Ports, input: ReleaseClaimInput) -> AppResult<Issue> {
    let agent = js_trim(&input.agent).to_owned();
    let reader = ports.reader();
    ensure_agent_exists(reader.as_ref(), &agent).await?;
    let key = parse_issue_key(&input.key)?.key;

    let tx = ports.begin().await.map_err(map_port)?;
    let result = async {
        let locked = tx.issues().lock_by_key(&key).await.map_err(map_port)?;
        let Some(locked) = locked else {
            return Err(ServiceError::new(
                ErrorCode::NotFound,
                format!("issue \"{key}\" not found"),
            )
            .into());
        };
        if locked.claimed_by.as_deref() != Some(agent.as_str()) {
            let claimed = locked.claimed_by.as_deref().unwrap_or("null");
            return Err(ServiceError::new(
                ErrorCode::ForbiddenTransition,
                format!(
                    "agent \"{agent}\" may not release issue \"{key}\" claimed by \"{claimed}\""
                ),
            )
            .into());
        }
        if locked.status != Status::InProgress {
            return Err(ServiceError::new(
                ErrorCode::IllegalTransition,
                format!(
                    "issue \"{key}\" cannot be released from \"{}\"",
                    locked.status
                ),
            )
            .into());
        }

        tx.issues()
            .update_status(UpdateIssueStatusInput {
                id: locked.id,
                status: Status::Todo,
                claimed_by: None,
            })
            .await
            .map_err(map_port)?;
        tx.events()
            .append(AppendIssueEventInput {
                issue_id: locked.id,
                kind: EventKind::Release,
                actor_type: ActorType::Agent,
                from_status: Some(Status::InProgress),
                to_status: Some(Status::Todo),
                body: None,
            })
            .await
            .map_err(map_port)?;

        let context = ResolvedContext {
            actor: ActorType::Agent,
            agent: Some(agent.clone()),
        };
        hydrate_issue(tx.as_ref(), locked.id, &context).await
    }
    .await;
    match result {
        Ok(issue) => {
            tx.commit().await.map_err(map_port)?;
            Ok(issue)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}

/// The claim transaction can fail either with a mapped application error or
/// with the port-level fence conflict that the caller handles specially.
enum ClaimTransactionError {
    App(AppError),
    Conflict,
}

impl From<AppError> for ClaimTransactionError {
    fn from(error: AppError) -> Self {
        ClaimTransactionError::App(error)
    }
}
