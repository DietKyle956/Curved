//! Comment use cases. Ported from `src/application/comments.ts`.

use curved_domain::{
    ActorType, ErrorCode, EventKind, IssueEvent, ServiceError, resolve_context,
    validate_comment_body,
};

use crate::error::{AppError, AppResult};
use crate::ports::{AppendIssueEventInput, Ports};
use crate::use_cases::agents::ensure_agent_exists;
use crate::use_cases::issues::get_issue;
use crate::use_cases::map_port;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentInput {
    pub key: String,
    pub body: String,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

pub async fn comment_on_issue(ports: &dyn Ports, input: CommentInput) -> AppResult<IssueEvent> {
    let body = validate_comment_body(&input.body)?;
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    let store = ports.reader();
    let mut agent_name: Option<String> = None;
    if context.actor == ActorType::Agent {
        let Some(agent) = context.agent.clone() else {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::Validation,
                "actor \"agent\" requires an agent identity",
            )));
        };
        ensure_agent_exists(store.as_ref(), &agent).await?;
        agent_name = Some(agent);
    }

    let issue = get_issue(
        store.as_ref(),
        &input.key,
        Some(context.actor.as_str()),
        agent_name.as_deref(),
    )
    .await?;
    if let (Some(agent_name), Some(claimed_by)) =
        (agent_name.as_deref(), issue.claimed_by.as_deref())
        && claimed_by != agent_name
    {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "agent \"{agent_name}\" may not comment on issue \"{}\" claimed by \"{claimed_by}\"",
                issue.key
            ),
        )));
    }

    let tx = ports.begin().await.map_err(map_port)?;
    let result = async {
        let event = tx
            .events()
            .append(AppendIssueEventInput {
                issue_id: issue.id,
                kind: EventKind::Comment,
                actor_type: context.actor,
                from_status: None,
                to_status: None,
                body: Some(body),
            })
            .await
            .map_err(map_port)?;
        Ok(event)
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
