//! Project use cases. Ported from `src/application/projects.ts`.

use curved_domain::{
    ActorType, DEFAULT_PROJECT_STATUS, ErrorCode, ProjectWithProgress, ServiceError,
    resolve_context, validate_project_date, validate_project_description, validate_project_key,
    validate_project_name, validate_project_priority, validate_project_status,
    validate_project_summary,
};

use crate::error::AppResult;
use crate::ports::{
    CreateProjectRecordInput, DeleteProjectInput as DeleteProjectRecordInput, ListProjectsInput,
    Ports, Store, UpdateProjectRecordInput,
};
use crate::use_cases::map_port;

#[derive(Debug, Clone, Default)]
pub struct CreateProjectInput {
    pub key: String,
    pub name: String,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<i64>,
    pub start_date: Option<String>,
    pub target_date: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ListProjectsOptions {
    pub include_archived: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateProjectInput {
    pub key: String,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    /// `None` leaves the column alone, `Some(None)` clears it.
    pub priority: Option<Option<i64>>,
    pub start_date: Option<Option<String>>,
    pub target_date: Option<Option<String>>,
    pub archived: Option<bool>,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DeleteProjectInput {
    pub key: String,
    /// The project key repeated by the caller. Deletion is irreversible, so the
    /// confirmation is enforced here rather than in a prompt.
    pub confirm_key: String,
    pub actor: Option<String>,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedProject {
    pub key: String,
}

/// Creates a project. Status starts at `planned` unless given; priority and
/// dates start empty. Field validation lives here, the duplicate-key check in
/// the repository.
pub async fn create_project(
    store: &dyn Store,
    input: CreateProjectInput,
) -> AppResult<ProjectWithProgress> {
    let key = validate_project_key(&input.key)?;
    let name = validate_project_name(&input.name)?;
    let summary = validate_project_summary(input.summary.as_deref().unwrap_or(""))?;
    let description = validate_project_description(input.description.as_deref().unwrap_or(""))?;
    let status = match input.status {
        None => DEFAULT_PROJECT_STATUS,
        Some(status) => validate_project_status(&status)?,
    };
    let priority = validate_project_priority(input.priority)?;
    let start_date = match input.start_date {
        None => None,
        Some(date) => Some(validate_project_date(&date, "startDate")?),
    };
    let target_date = match input.target_date {
        None => None,
        Some(date) => Some(validate_project_date(&date, "targetDate")?),
    };

    store
        .projects()
        .create(CreateProjectRecordInput {
            key,
            name,
            summary,
            description,
            status,
            priority,
            start_date,
            target_date,
        })
        .await
        .map_err(map_port)
}

/// Lists projects ordered by key, excluding archived ones by default.
pub async fn list_projects(
    store: &dyn Store,
    options: Option<ListProjectsOptions>,
) -> AppResult<Vec<ProjectWithProgress>> {
    store
        .projects()
        .list(ListProjectsInput {
            include_archived: options.is_some_and(|options| options.include_archived),
        })
        .await
        .map_err(map_port)
}

/// Reads one project with its issue progress; unknown keys are not found.
pub async fn get_project(store: &dyn Store, key: &str) -> AppResult<ProjectWithProgress> {
    let project = store
        .projects()
        .find_with_progress_by_key(key)
        .await
        .map_err(map_port)?;
    let Some(project) = project else {
        return Err(
            ServiceError::new(ErrorCode::NotFound, format!("project \"{key}\" not found")).into(),
        );
    };
    Ok(project)
}

/// Edits a project's mutable fields; `null` clears priority or a date, and
/// `priority: null` is distinct from an absent key. Only humans may edit.
/// Project status is not a state machine, so any of the six values is accepted.
pub async fn update_project(
    ports: &dyn Ports,
    input: UpdateProjectInput,
) -> AppResult<ProjectWithProgress> {
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if context.actor != ActorType::Human {
        return Err(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not edit project \"{}\"",
                context.actor, input.key
            ),
        )
        .into());
    }
    if input.name.is_none()
        && input.summary.is_none()
        && input.description.is_none()
        && input.status.is_none()
        && input.priority.is_none()
        && input.start_date.is_none()
        && input.target_date.is_none()
        && input.archived.is_none()
    {
        return Err(ServiceError::new(
            ErrorCode::Validation,
            "at least one project field is required",
        )
        .into());
    }

    let name = match input.name {
        None => None,
        Some(name) => Some(validate_project_name(&name)?),
    };
    let summary = match input.summary {
        None => None,
        Some(summary) => Some(validate_project_summary(&summary)?),
    };
    let description = match input.description {
        None => None,
        Some(description) => Some(validate_project_description(&description)?),
    };
    let status = match input.status {
        None => None,
        Some(status) => Some(validate_project_status(&status)?),
    };
    let priority = match input.priority {
        None => None,
        Some(priority) => Some(validate_project_priority(priority)?),
    };
    let start_date = match input.start_date {
        None => None,
        Some(None) => Some(None),
        Some(Some(date)) => Some(Some(validate_project_date(&date, "startDate")?)),
    };
    let target_date = match input.target_date {
        None => None,
        Some(None) => Some(None),
        Some(Some(date)) => Some(Some(validate_project_date(&date, "targetDate")?)),
    };
    let key = input.key;

    let tx = ports.begin().await.map_err(map_port)?;
    let result = async {
        let updated = tx
            .projects()
            .update(UpdateProjectRecordInput {
                key: key.clone(),
                name,
                summary,
                description,
                status,
                priority,
                start_date,
                target_date,
                archived: input.archived,
            })
            .await
            .map_err(map_port)?;
        match updated {
            Some(project) => Ok(project),
            None => Err(ServiceError::new(
                ErrorCode::NotFound,
                format!("project \"{key}\" not found"),
            )
            .into()),
        }
    }
    .await;
    match result {
        Ok(project) => {
            tx.commit().await.map_err(map_port)?;
            Ok(project)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}

/// Deletes a project and everything it owns: its issues, their timeline events,
/// its labels and label links, and every blocking relation that touched one of
/// its issues. Human only, and there is no restore: archived projects delete the
/// same way as active ones.
pub async fn delete_project(
    ports: &dyn Ports,
    input: DeleteProjectInput,
) -> AppResult<DeletedProject> {
    let context = resolve_context(input.actor.as_deref(), input.agent.as_deref())?;
    if context.actor != ActorType::Human {
        return Err(ServiceError::new(
            ErrorCode::ForbiddenTransition,
            format!(
                "actor \"{}\" may not delete project \"{}\"",
                context.actor, input.key
            ),
        )
        .into());
    }
    if input.confirm_key != input.key {
        return Err(ServiceError::new(
            ErrorCode::Validation,
            format!(
                "deleting project \"{}\" requires the same key as confirmKey",
                input.key
            ),
        )
        .into());
    }
    let key = input.key;

    let tx = ports.begin().await.map_err(map_port)?;
    let result = async {
        let deleted = tx
            .projects()
            .delete(DeleteProjectRecordInput { key: key.clone() })
            .await
            .map_err(map_port)?;
        if !deleted {
            return Err(ServiceError::new(
                ErrorCode::NotFound,
                format!("project \"{key}\" not found"),
            )
            .into());
        }
        Ok(DeletedProject { key: key.clone() })
    }
    .await;
    match result {
        Ok(deleted) => {
            tx.commit().await.map_err(map_port)?;
            Ok(deleted)
        }
        Err(error) => {
            tx.rollback().await;
            Err(error)
        }
    }
}
