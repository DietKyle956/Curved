//! Block/unblock use cases. Ported from `src/application/blocking.ts`.

use curved_domain::{
    ActorType, ErrorCode, EventKind, Issue, ResolvedContext, ServiceError, Status, js_trim,
    parse_issue_key, resolve_context, validate_block_reason,
};

use crate::error::AppResult;
use crate::ports::{
    AppendIssueEventInput, BlockIssueInput as BlockIssueRecordInput, Ports,
    UnblockIssueInput as UnblockIssueRecordInput,
};
use crate::read_model::hydrate_issue;
use crate::use_cases::agents::ensure_agent_exists;
use crate::use_cases::map_port;

#[derive(Debug, Clone, Default)]
pub struct BlockIssueInput {
    pub key: String,
    pub agent: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct UnblockIssueInput {
    pub key: String,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

/// Blocks an agent's claimed issue: the claim is released, the issue returns to
/// the backlog, and the reason is recorded on the row. Ownership is checked
/// here explicitly because this is not a generic status move.
pub async fn block_issue(ports: &dyn Ports, input: BlockIssueInput) -> AppResult<Issue> {
    let reason = validate_block_reason(&input.reason)?;
    let agent = js_trim(&input.agent).to_owned();
    if agent.is_empty() {
        return Err(ServiceError::new(
            ErrorCode::Validation,
            "actor \"agent\" requires an agent identity",
        )
        .into());
    }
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
                format!("agent \"{agent}\" may not block issue \"{key}\" claimed by \"{claimed}\""),
            )
            .into());
        }
        if locked.status != Status::InProgress {
            return Err(ServiceError::new(
                ErrorCode::IllegalTransition,
                format!(
                    "issue \"{key}\" cannot be blocked from \"{}\"",
                    locked.status
                ),
            )
            .into());
        }

        tx.issues()
            .block(BlockIssueRecordInput {
                id: locked.id,
                reason: reason.clone(),
            })
            .await
            .map_err(map_port)?;
        tx.events()
            .append(AppendIssueEventInput {
                issue_id: locked.id,
                kind: EventKind::Blocked,
                actor_type: ActorType::Agent,
                from_status: Some(Status::InProgress),
                to_status: Some(Status::Todo),
                body: Some(reason),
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

/// Clears a block. Only a human may do this, and the issue must actually be
/// blocked; status and claim are left untouched.
pub async fn unblock_issue(ports: &dyn Ports, input: UnblockIssueInput) -> AppResult<Issue> {
    let key = parse_issue_key(&input.key)?.key;
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if context.actor != ActorType::Human {
        return Err(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not unblock issue \"{key}\"",
                context.actor
            ),
        )
        .into());
    }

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
        if locked.blocked_reason.is_none() {
            return Err(ServiceError::new(
                ErrorCode::Validation,
                format!("issue \"{key}\" is not blocked"),
            )
            .into());
        }

        tx.issues()
            .unblock(UnblockIssueRecordInput { id: locked.id })
            .await
            .map_err(map_port)?;
        tx.events()
            .append(AppendIssueEventInput {
                issue_id: locked.id,
                kind: EventKind::Unblocked,
                actor_type: ActorType::Human,
                from_status: None,
                to_status: None,
                body: None,
            })
            .await
            .map_err(map_port)?;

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
