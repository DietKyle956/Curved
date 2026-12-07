//! Feature use cases. Ported from `src/application/features.ts`.

use chrono::SecondsFormat;
use curved_domain::{
    ActorType, ErrorCode, Feature, ServiceError, allowed_feature_transitions,
    is_legal_feature_transition, resolve_context, validate_feature_description,
    validate_feature_number, validate_feature_status, validate_feature_title, validate_project_key,
};

use crate::error::AppResult;
use crate::ports::{
    CreateFeatureRecordInput, FeatureRecord, ListFeaturesFilter, LockFeatureByNumberInput, Ports,
    Store, UpdateFeatureStatusInput,
};
use crate::use_cases::map_port;

#[derive(Debug, Clone, Default)]
pub struct CreateFeatureInput {
    pub project: String,
    pub title: String,
    pub description: Option<String>,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ListFeaturesInput {
    pub project: String,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MoveFeatureInput {
    pub project: String,
    pub number: i32,
    pub status: String,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

fn to_feature(record: FeatureRecord) -> Feature {
    Feature {
        id: record.id,
        project_id: record.project_id,
        project_key: record.project_key,
        number: record.number,
        title: record.title,
        description: record.description,
        status: record.status,
        allowed_transitions: allowed_feature_transitions(record.status).to_vec(),
        created_at: record
            .created_at
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        updated_at: record
            .updated_at
            .to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

/// Adds a feature to a project's numbered list. Humans and agents may both
/// plan one; the number and starting status are assigned by the repository.
pub async fn create_feature(ports: &dyn Ports, input: CreateFeatureInput) -> AppResult<Feature> {
    let project = validate_project_key(&input.project)?;
    let title = validate_feature_title(&input.title)?;
    let description = validate_feature_description(input.description.as_deref().unwrap_or(""))?;
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if !matches!(context.actor, ActorType::Human | ActorType::Agent) {
        return Err(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not create features in project \"{project}\"",
                context.actor
            ),
        )
        .into());
    }

    let tx = ports.begin().await.map_err(map_port)?;
    let result = async {
        let created = tx
            .features()
            .create(CreateFeatureRecordInput {
                project_key: project.clone(),
                title,
                description,
            })
            .await
            .map_err(map_port)?;
        match created {
            Some(record) => Ok(to_feature(record)),
            None => Err(ServiceError::new(
                ErrorCode::NotFound,
                format!("project \"{project}\" not found"),
            )
            .into()),
        }
    }
    .await;
    match result {
        Ok(feature) => {
            tx.commit().await.map_err(map_port)?;
            Ok(feature)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}

/// Lists a project's features in number order, optionally narrowed to one
/// status. Reading needs no actor.
pub async fn list_features(store: &dyn Store, input: ListFeaturesInput) -> AppResult<Vec<Feature>> {
    let project = validate_project_key(&input.project)?;
    let status = match input.status {
        None => None,
        Some(status) => Some(validate_feature_status(&status)?),
    };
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

    let rows = store
        .features()
        .list(ListFeaturesFilter {
            project_key: project,
            status,
        })
        .await
        .map_err(map_port)?;
    Ok(rows.into_iter().map(to_feature).collect())
}

/// Moves a feature along the closed planned/in_progress/done graph. The move is
/// human only: features are plan state, not agent work.
pub async fn move_feature(ports: &dyn Ports, input: MoveFeatureInput) -> AppResult<Feature> {
    let project = validate_project_key(&input.project)?;
    validate_feature_number(i64::from(input.number))?;
    let number = input.number;
    let status = validate_feature_status(&input.status)?;
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if context.actor != ActorType::Human {
        return Err(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!("actor \"{}\" may not move features", context.actor),
        )
        .into());
    }

    let tx = ports.begin().await.map_err(map_port)?;
    let result = async {
        let locked = tx
            .features()
            .lock_by_number(LockFeatureByNumberInput {
                project_key: project.clone(),
                number,
            })
            .await
            .map_err(map_port)?;
        let Some(locked) = locked else {
            return Err(ServiceError::new(
                ErrorCode::NotFound,
                format!("feature F{number} not found in project \"{project}\""),
            )
            .into());
        };
        if !is_legal_feature_transition(locked.status, status) {
            return Err(ServiceError::new(
                ErrorCode::IllegalTransition,
                format!(
                    "feature F{number} cannot move from \"{}\" to \"{status}\"",
                    locked.status
                ),
            )
            .into());
        }

        let updated = tx
            .features()
            .update_status(UpdateFeatureStatusInput {
                id: locked.id,
                status,
            })
            .await
            .map_err(map_port)?;
        Ok(to_feature(updated))
    }
    .await;
    match result {
        Ok(feature) => {
            tx.commit().await.map_err(map_port)?;
            Ok(feature)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}
