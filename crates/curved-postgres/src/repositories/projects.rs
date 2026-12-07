//! Project rows, per-status issue progress, and the cascade delete.
//!
//! Ports `src/adapters/postgres/repositories/projects.ts` statement for
//! statement: same column list, lateral progress counts, presence-boolean
//! patch, and transaction-local purge GUC before the cascade delete.

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use curved_application::ports::{
    CreateProjectRecordInput, DeleteProjectInput, ListProjectsInput, PortError, ProjectRepository,
    UpdateProjectRecordInput,
};
use curved_domain::{
    ByStatus, Priority, Project, ProjectProgress, ProjectStatus, ProjectWithProgress,
    empty_progress,
};
use sqlx::FromRow;

use crate::db::{self, PgStore};

/// Plain project columns; dates are cast to text so sqlx never builds date
/// values.
const PROJECT_COLUMNS: &str = "p.id, p.key, p.name, p.summary, p.description, p.status, p.priority,
       p.start_date::text as start_date, p.target_date::text as target_date,
       p.archived_at, p.next_number, p.created_at, p.updated_at";

/// Per-project issue counts, correlated on the outer `projects p` row.
const PROGRESS_COUNTS: &str = "cross join lateral (
         select count(*)::int as total,
                count(*) filter (where i.status = 'backlog')::int as backlog,
                count(*) filter (where i.status = 'todo')::int as todo,
                count(*) filter (where i.status = 'in_progress')::int as in_progress,
                count(*) filter (where i.status = 'in_review')::int as in_review,
                count(*) filter (where i.status = 'done')::int as done
         from issues i
         where i.project_id = p.id and not i.is_spec
       ) c";

#[derive(Debug, FromRow)]
struct ProjectRow {
    id: i32,
    key: String,
    name: String,
    summary: String,
    description: String,
    status: String,
    priority: Option<i32>,
    start_date: Option<String>,
    target_date: Option<String>,
    archived_at: Option<DateTime<Utc>>,
    next_number: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, FromRow)]
struct ProjectProgressRow {
    id: i32,
    key: String,
    name: String,
    summary: String,
    description: String,
    status: String,
    priority: Option<i32>,
    start_date: Option<String>,
    target_date: Option<String>,
    archived_at: Option<DateTime<Utc>>,
    next_number: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    total: i32,
    backlog: i32,
    todo: i32,
    in_progress: i32,
    in_review: i32,
    done: i32,
}

/// JS `toISOString()`: millisecond precision, UTC `Z`.
fn iso(timestamp: DateTime<Utc>) -> String {
    timestamp.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn project_status(raw: String) -> Result<ProjectStatus, PortError> {
    ProjectStatus::parse(&raw)
        .ok_or_else(|| db::invariant(format!("unknown project status \"{raw}\"")))
}

fn priority(raw: i32) -> Result<Priority, PortError> {
    let raw = u8::try_from(raw)
        .map_err(|error| db::invariant(format!("invalid project priority: {error}")))?;
    Priority::try_from(raw).map_err(|error| db::invariant(error.to_string()))
}

impl ProjectRow {
    fn into_project(self) -> Result<Project, PortError> {
        Ok(Project {
            id: self.id,
            key: self.key,
            name: self.name,
            summary: self.summary,
            description: self.description,
            status: project_status(self.status)?,
            priority: self.priority.map(priority).transpose()?,
            start_date: self.start_date,
            target_date: self.target_date,
            archived_at: self.archived_at.map(iso),
            next_number: self.next_number,
            created_at: iso(self.created_at),
            updated_at: iso(self.updated_at),
        })
    }
}

impl ProjectProgressRow {
    fn into_project(self) -> Result<Project, PortError> {
        Ok(Project {
            id: self.id,
            key: self.key,
            name: self.name,
            summary: self.summary,
            description: self.description,
            status: project_status(self.status)?,
            priority: self.priority.map(priority).transpose()?,
            start_date: self.start_date,
            target_date: self.target_date,
            archived_at: self.archived_at.map(iso),
            next_number: self.next_number,
            created_at: iso(self.created_at),
            updated_at: iso(self.updated_at),
        })
    }

    fn to_progress(&self) -> ProjectProgress {
        ProjectProgress {
            total: i64::from(self.total),
            done: i64::from(self.done),
            by_status: ByStatus {
                backlog: i64::from(self.backlog),
                todo: i64::from(self.todo),
                in_progress: i64::from(self.in_progress),
                in_review: i64::from(self.in_review),
                done: i64::from(self.done),
            },
        }
    }
}

impl ProjectProgressRow {
    fn into_project_with_progress(self) -> Result<ProjectWithProgress, PortError> {
        let progress = self.to_progress();
        let project = ProjectProgressRow::into_project(self)?;
        Ok(ProjectWithProgress::new(project, progress))
    }
}

/// Parses an already-validated `YYYY-MM-DD` string for a `date` bind.
fn date(raw: &str) -> Result<NaiveDate, PortError> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .map_err(|error| db::invariant(format!("invalid project date \"{raw}\": {error}")))
}

async fn find_with_progress_by_key(
    store: &PgStore,
    key: &str,
) -> Result<Option<ProjectWithProgress>, PortError> {
    let sql = format!(
        "select {PROJECT_COLUMNS},
              c.total, c.backlog, c.todo, c.in_progress, c.in_review, c.done
       from projects p
       {PROGRESS_COUNTS}
       where p.key = $1"
    );
    let row = store
        .fetch_optional(sqlx::query_as::<_, ProjectProgressRow>(&sql).bind(key))
        .await
        .map_err(db::backend)?;
    row.map(ProjectProgressRow::into_project_with_progress)
        .transpose()
}

#[async_trait]
impl ProjectRepository for PgStore {
    async fn create(
        &self,
        input: CreateProjectRecordInput,
    ) -> Result<ProjectWithProgress, PortError> {
        let key = input.key.clone();
        let sql = format!(
            "insert into projects as p
             (key, name, summary, description, status, priority, start_date, target_date)
           values ($1, $2, $3, $4, $5, $6, $7::date, $8::date)
           returning {PROJECT_COLUMNS}"
        );
        let start_date = input.start_date.as_deref().map(date).transpose()?;
        let target_date = input.target_date.as_deref().map(date).transpose()?;
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, ProjectRow>(&sql)
                    .bind(&input.key)
                    .bind(&input.name)
                    .bind(&input.summary)
                    .bind(&input.description)
                    .bind(input.status.as_str())
                    .bind(input.priority.map(|value| i32::from(value.get())))
                    .bind(start_date)
                    .bind(target_date),
            )
            .await
            .map_err(|error| {
                db::duplicate(error, format!("project key \"{key}\" already exists"))
            })?;
        let Some(row) = row else {
            return Err(db::invariant("project insert returned no row"));
        };
        Ok(ProjectWithProgress::new(
            row.into_project()?,
            empty_progress(),
        ))
    }

    async fn list(&self, input: ListProjectsInput) -> Result<Vec<ProjectWithProgress>, PortError> {
        let sql = format!(
            "select {PROJECT_COLUMNS},
                c.total, c.backlog, c.todo, c.in_progress, c.in_review, c.done
         from projects p
         {PROGRESS_COUNTS}
         where ($1::boolean or p.archived_at is null)
         order by p.key asc"
        );
        let rows = self
            .fetch_all(sqlx::query_as::<_, ProjectProgressRow>(&sql).bind(input.include_archived))
            .await
            .map_err(db::backend)?;
        rows.into_iter()
            .map(ProjectProgressRow::into_project_with_progress)
            .collect()
    }

    async fn find_by_key(&self, key: &str) -> Result<Option<Project>, PortError> {
        let sql = format!(
            "select {PROJECT_COLUMNS}
         from projects p
         where p.key = $1"
        );
        let row = self
            .fetch_optional(sqlx::query_as::<_, ProjectRow>(&sql).bind(key))
            .await
            .map_err(db::backend)?;
        row.map(ProjectRow::into_project).transpose()
    }

    async fn find_with_progress_by_key(
        &self,
        key: &str,
    ) -> Result<Option<ProjectWithProgress>, PortError> {
        find_with_progress_by_key(self, key).await
    }

    async fn update(
        &self,
        input: UpdateProjectRecordInput,
    ) -> Result<Option<ProjectWithProgress>, PortError> {
        let priority_set = input.priority.is_some();
        let priority_value = input.priority.flatten().map(|value| i32::from(value.get()));
        let start_date_set = input.start_date.is_some();
        let start_date = input
            .start_date
            .flatten()
            .as_deref()
            .map(date)
            .transpose()?;
        let target_date_set = input.target_date.is_some();
        let target_date = input
            .target_date
            .flatten()
            .as_deref()
            .map(date)
            .transpose()?;
        let archived_set = input.archived.is_some();
        let archived = input.archived == Some(true);

        let sql = "update projects p
         set name = coalesce($2, p.name),
             summary = coalesce($3, p.summary),
             description = coalesce($4, p.description),
             status = coalesce($5, p.status),
             priority = case when $6::boolean then $7::integer else p.priority end,
             start_date = case when $8::boolean then $9::date else p.start_date end,
             target_date = case when $10::boolean then $11::date else p.target_date end,
             archived_at = case when $12::boolean
               then (case when $13::boolean then now() else null end)
               else p.archived_at end,
             updated_at = now()
         where p.key = $1
         returning p.id";
        let updated = self
            .fetch_optional(
                sqlx::query_as::<_, (i32,)>(sql)
                    .bind(&input.key)
                    .bind(input.name.clone())
                    .bind(input.summary.clone())
                    .bind(input.description.clone())
                    .bind(input.status.map(ProjectStatus::as_str))
                    .bind(priority_set)
                    .bind(priority_value)
                    .bind(start_date_set)
                    .bind(start_date)
                    .bind(target_date_set)
                    .bind(target_date)
                    .bind(archived_set)
                    .bind(archived),
            )
            .await
            .map_err(db::backend)?;
        if updated.is_none() {
            return Ok(None);
        }
        find_with_progress_by_key(self, &input.key).await
    }

    async fn delete(&self, input: DeleteProjectInput) -> Result<bool, PortError> {
        // The append-only trigger accepts DELETE only while this flag is on; it
        // is transaction-local, so the permission ends with the delete
        // transaction. Both statements share one connection.
        let mut connection = self.acquire().await.map_err(db::backend)?;
        sqlx::query("select set_config('curved.purge_issue_history', 'on', true)")
            .execute(&mut *connection)
            .await
            .map_err(db::backend)?;
        let rows = sqlx::query_as::<_, (i32,)>("delete from projects where key = $1 returning id")
            .bind(&input.key)
            .fetch_all(&mut *connection)
            .await
            .map_err(db::backend)?;
        Ok(!rows.is_empty())
    }
}
