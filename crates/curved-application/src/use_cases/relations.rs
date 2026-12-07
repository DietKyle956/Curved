//! Blocking-relation use cases. Ported from `src/application/relations.ts`.

use curved_domain::{
    ActorType, ErrorCode, EventKind, Issue, ResolvedContext, ServiceError, may_change_relations,
    parse_issue_key, resolve_context,
};

use crate::error::{AppError, AppResult};
use crate::ports::{AppendIssueEventInput, Ports, RelationInput};
use crate::read_model::hydrate_issue;
use crate::use_cases::map_port;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddRelationInput {
    pub blocked: String,
    pub blocking: String,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveRelationInput {
    pub blocked: String,
    pub blocking: String,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

/// Builds the `relation` event body in the TypeScript insertion order:
/// `blocking`, `blocked`, then `removed` and `agent` when present.
fn relation_body(blocking: &str, blocked: &str, removed: bool, agent: Option<&str>) -> String {
    let mut body = serde_json::Map::new();
    body.insert(
        "blocking".to_owned(),
        serde_json::Value::String(blocking.to_owned()),
    );
    body.insert(
        "blocked".to_owned(),
        serde_json::Value::String(blocked.to_owned()),
    );
    if removed {
        body.insert("removed".to_owned(), serde_json::Value::Bool(true));
    }
    if let Some(agent) = agent {
        body.insert(
            "agent".to_owned(),
            serde_json::Value::String(agent.to_owned()),
        );
    }
    serde_json::Value::Object(body).to_string()
}

fn require_agent_identity(context: &ResolvedContext) -> AppResult<()> {
    if context.actor == ActorType::Agent && context.agent.is_none() {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::Validation,
            "actor \"agent\" requires an agent identity; use --as-agent or pass --agent <name>",
        )));
    }
    Ok(())
}

/// Parses both keys and rejects a self edge, returning the canonical keys.
fn parse_relation_keys(blocked: &str, blocking: &str) -> AppResult<(String, String)> {
    let blocked_key = parse_issue_key(blocked)?.key;
    let blocking_key = parse_issue_key(blocking)?.key;
    if blocked_key == blocking_key {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::Validation,
            format!("issue \"{blocked_key}\" cannot block itself"),
        )));
    }
    Ok((blocked_key, blocking_key))
}

/// Records that one issue blocks another. Humans and agents may add a relation;
/// the git and system actors may not. Any existing issue in any project may sit
/// on either side, including cross-project edges and specs, and neither issue
/// needs a claim. The edge is idempotent: a duplicate add writes no second event.
/// Agent events carry the agent name in the body, so an agent actor requires a
/// non-empty agent identity.
pub async fn add_relation(ports: &dyn Ports, input: AddRelationInput) -> AppResult<Issue> {
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if !may_change_relations(context.actor) {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not add a relation to issue \"{}\"",
                context.actor.as_str(),
                input.blocked
            ),
        )));
    }
    require_agent_identity(&context)?;

    let (blocked_key, blocking_key) = parse_relation_keys(&input.blocked, &input.blocking)?;

    let store = ports.reader();
    let blocked = store
        .issues()
        .find_by_key(&blocked_key)
        .await
        .map_err(map_port)?;
    let Some(blocked) = blocked else {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::NotFound,
            format!("issue \"{blocked_key}\" not found"),
        )));
    };
    let blocking = store
        .issues()
        .find_by_key(&blocking_key)
        .await
        .map_err(map_port)?;
    let Some(blocking) = blocking else {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::NotFound,
            format!("issue \"{blocking_key}\" not found"),
        )));
    };

    let tx = ports.begin().await.map_err(map_port)?;
    let result: AppResult<Issue> = async {
        let inserted = tx
            .relations()
            .add(RelationInput {
                blocking_issue_id: blocking.id,
                blocked_issue_id: blocked.id,
            })
            .await
            .map_err(map_port)?;
        if inserted {
            tx.events()
                .append(AppendIssueEventInput {
                    issue_id: blocked.id,
                    kind: EventKind::Relation,
                    actor_type: context.actor,
                    from_status: None,
                    to_status: None,
                    body: Some(relation_body(
                        &blocking_key,
                        &blocked_key,
                        false,
                        context.agent.as_deref(),
                    )),
                })
                .await
                .map_err(map_port)?;
        }

        hydrate_issue(tx.as_ref(), blocked.id, &context).await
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

/// Removes a blocking relation. Humans and agents may remove a relation; the git
/// and system actors may not. Any existing issue in any project may sit on
/// either side, including cross-project edges and specs, and neither issue needs
/// a claim. The edge removal is idempotent: a missing edge writes no event.
/// Agent events carry the agent name in the body, so an agent actor requires a
/// non-empty agent identity.
pub async fn remove_relation(ports: &dyn Ports, input: RemoveRelationInput) -> AppResult<Issue> {
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if !may_change_relations(context.actor) {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not remove a relation from issue \"{}\"",
                context.actor.as_str(),
                input.blocked
            ),
        )));
    }
    require_agent_identity(&context)?;

    let (blocked_key, blocking_key) = parse_relation_keys(&input.blocked, &input.blocking)?;

    let store = ports.reader();
    let blocked = store
        .issues()
        .find_by_key(&blocked_key)
        .await
        .map_err(map_port)?;
    let Some(blocked) = blocked else {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::NotFound,
            format!("issue \"{blocked_key}\" not found"),
        )));
    };
    let blocking = store
        .issues()
        .find_by_key(&blocking_key)
        .await
        .map_err(map_port)?;
    let Some(blocking) = blocking else {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::NotFound,
            format!("issue \"{blocking_key}\" not found"),
        )));
    };

    let tx = ports.begin().await.map_err(map_port)?;
    let result: AppResult<Issue> = async {
        let removed = tx
            .relations()
            .remove(RelationInput {
                blocking_issue_id: blocking.id,
                blocked_issue_id: blocked.id,
            })
            .await
            .map_err(map_port)?;
        if removed {
            tx.events()
                .append(AppendIssueEventInput {
                    issue_id: blocked.id,
                    kind: EventKind::Relation,
                    actor_type: context.actor,
                    from_status: None,
                    to_status: None,
                    body: Some(relation_body(
                        &blocking_key,
                        &blocked_key,
                        true,
                        context.agent.as_deref(),
                    )),
                })
                .await
                .map_err(map_port)?;
        }

        hydrate_issue(tx.as_ref(), blocked.id, &context).await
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
