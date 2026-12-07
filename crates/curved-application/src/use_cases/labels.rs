//! Label use cases. Ported from `src/application/labels.ts`.

use curved_domain::{
    ActorType, ErrorCode, EventKind, Issue, ServiceError, normalize_labels, parse_issue_key,
    resolve_context,
};

use crate::error::{AppError, AppResult};
use crate::ports::{AppendIssueEventInput, Ports, ReplaceLabelsInput};
use crate::read_model::hydrate_issue;
use crate::use_cases::map_port;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetIssueLabelsInput {
    pub key: String,
    pub labels: Vec<String>,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

/// Replaces an issue's label set. Labels are scoped to the issue's project and
/// created on first use. The whole replacement is one `labels` event so the
/// timeline records who changed the set, not each row.
pub async fn set_issue_labels(ports: &dyn Ports, input: SetIssueLabelsInput) -> AppResult<Issue> {
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    let key = parse_issue_key(&input.key)?.key;
    if context.actor != ActorType::Human {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not set labels on issue \"{key}\"",
                context.actor.as_str()
            ),
        )));
    }
    let names = normalize_labels(&input.labels)?;

    let tx = ports.begin().await.map_err(map_port)?;
    let result: AppResult<Issue> = async {
        let issue = tx.issues().find_by_key(&key).await.map_err(map_port)?;
        let Some(issue) = issue else {
            return Err(AppError::Service(ServiceError::new(
                ErrorCode::NotFound,
                format!("issue \"{key}\" not found"),
            )));
        };

        tx.labels()
            .replace(ReplaceLabelsInput {
                issue_id: issue.id,
                project_id: issue.project_id,
                names: names.clone(),
            })
            .await
            .map_err(map_port)?;

        let mut body = serde_json::Map::new();
        body.insert(
            "labels".to_owned(),
            serde_json::Value::Array(
                names
                    .iter()
                    .map(|name| serde_json::Value::String(name.clone()))
                    .collect(),
            ),
        );
        tx.events()
            .append(AppendIssueEventInput {
                issue_id: issue.id,
                kind: EventKind::Labels,
                actor_type: ActorType::Human,
                from_status: None,
                to_status: None,
                body: Some(serde_json::Value::Object(body).to_string()),
            })
            .await
            .map_err(map_port)?;

        hydrate_issue(
            tx.as_ref(),
            issue.id,
            &curved_domain::ResolvedContext {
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
