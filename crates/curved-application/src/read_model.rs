//! Projection of stored issue rows into the domain `Issue` shape, including the
//! reading actor's `allowed_transitions`.
//!
//! Mirrors `src/application/issue-read-model.ts`.

use chrono::SecondsFormat;
use curved_domain::{
    Issue, IssueFeature, IssueMeta, ResolvedContext, TransitionContext, allowed_transitions,
    empty_meta,
};

use crate::error::{AppError, AppResult};
use crate::ports::{IssueRecord, Store};

/// Projects a stored issue row through the reading actor's context.
pub fn to_issue(record: &IssueRecord, context: &ResolvedContext, meta: &IssueMeta) -> Issue {
    Issue {
        id: record.id,
        key: record.key.clone(),
        project_id: record.project_id,
        project_key: record.project_key.clone(),
        number: record.number,
        title: record.title.clone(),
        description: record.description.clone(),
        status: record.status,
        is_spec: record.is_spec,
        allowed_transitions: allowed_transitions(
            record.status,
            TransitionContext {
                actor: context.actor,
                agent: context.agent.as_deref(),
                claimed_by: record.claimed_by.as_deref(),
                is_spec: record.is_spec,
            },
        ),
        priority: record.priority,
        parent_id: record.parent_id,
        parent_key: record.parent_key.clone(),
        blocked_reason: record.blocked_reason.clone(),
        claimed_by: record.claimed_by.clone(),
        labels: meta.labels.clone(),
        relations: meta.relations.clone(),
        feature: match (
            record.feature_number,
            record.feature_title.clone(),
            record.feature_status,
        ) {
            (Some(number), Some(title), Some(status)) => Some(IssueFeature {
                number,
                title,
                status,
            }),
            _ => None,
        },
        created_at: record
            .created_at
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        updated_at: record
            .updated_at
            .to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

/// Reads an issue back by id, projecting it through the caller's context.
pub async fn hydrate_issue(
    store: &dyn Store,
    id: i32,
    context: &ResolvedContext,
) -> AppResult<Issue> {
    let record = store
        .issues()
        .find_by_id(id)
        .await
        .map_err(AppError::internal)?;
    let Some(record) = record else {
        return Err(AppError::internal(format!(
            "issue {id} could not be read back"
        )));
    };
    let meta = store
        .meta()
        .load_for_ids(&[id])
        .await
        .map_err(AppError::internal)?
        .remove(&id)
        .unwrap_or_else(empty_meta);
    Ok(to_issue(&record, context, &meta))
}
