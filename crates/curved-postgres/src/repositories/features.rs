//! Project feature rows: serialized number allocation, listing, locking, and
//! status updates.
//!
//! Ports `src/adapters/postgres/repositories/features.ts` statement for
//! statement: the project row lock precedes the `max(number) + 1` insert, and
//! every read joins the owning project key.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use curved_application::ports::{
    CreateFeatureRecordInput, FeatureRecord, FeatureRepository, ListFeaturesFilter,
    LockFeatureByNumberInput, LockedFeatureRecord, PortError, UpdateFeatureStatusInput,
};
use curved_domain::FeatureStatus;
use sqlx::FromRow;

use crate::db::{self, PgStore};

const FEATURE_COLUMNS: &str = "f.id, f.project_id, p.key as project_key, f.number, f.title,
       f.description, f.status, f.created_at, f.updated_at";

#[derive(Debug, FromRow)]
struct FeatureRow {
    id: i32,
    project_id: i32,
    project_key: String,
    number: i32,
    title: String,
    description: String,
    status: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, FromRow)]
struct IdRow {
    id: i32,
}

#[derive(Debug, FromRow)]
struct LockedFeatureRow {
    id: i32,
    status: String,
}

fn feature_status(raw: String) -> Result<FeatureStatus, PortError> {
    FeatureStatus::parse(&raw)
        .ok_or_else(|| db::invariant(format!("unknown feature status \"{raw}\"")))
}

impl FeatureRow {
    fn into_record(self) -> Result<FeatureRecord, PortError> {
        Ok(FeatureRecord {
            id: self.id,
            project_id: self.project_id,
            project_key: self.project_key,
            number: self.number,
            title: self.title,
            description: self.description,
            status: feature_status(self.status)?,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[async_trait]
impl FeatureRepository for PgStore {
    async fn create(
        &self,
        input: CreateFeatureRecordInput,
    ) -> Result<Option<FeatureRecord>, PortError> {
        // The project row lock serializes number allocation per project; the
        // insert then reads max(number) in a fresh statement, so it never uses
        // a snapshot taken before the lock.
        let mut connection = self.acquire().await.map_err(db::backend)?;
        let project =
            sqlx::query_as::<_, IdRow>("select id from projects where key = $1 for update")
                .bind(&input.project_key)
                .fetch_optional(&mut *connection)
                .await
                .map_err(db::backend)?;
        let Some(project) = project else {
            return Ok(None);
        };

        let created = sqlx::query_as::<_, IdRow>(
            "insert into project_features (project_id, number, title, description)
         select p.id,
                coalesce((select max(f2.number) from project_features f2 where f2.project_id = p.id), 0) + 1,
                $2, $3
         from projects p
         where p.id = $1
         returning id",
        )
        .bind(project.id)
        .bind(&input.title)
        .bind(&input.description)
        .fetch_optional(&mut *connection)
        .await
        .map_err(db::backend)?;
        let Some(created) = created else {
            return Ok(None);
        };

        let sql = format!(
            "select {FEATURE_COLUMNS}
         from project_features f
         join projects p on p.id = f.project_id
         where f.id = $1"
        );
        let row = sqlx::query_as::<_, FeatureRow>(&sql)
            .bind(created.id)
            .fetch_optional(&mut *connection)
            .await
            .map_err(db::backend)?;
        let Some(row) = row else {
            return Err(db::invariant("created feature could not be read back"));
        };
        Ok(Some(row.into_record()?))
    }

    async fn list(&self, input: ListFeaturesFilter) -> Result<Vec<FeatureRecord>, PortError> {
        let status_filter = if input.status.is_some() {
            "and f.status = $2"
        } else {
            ""
        };
        let sql = format!(
            "select {FEATURE_COLUMNS}
         from project_features f
         join projects p on p.id = f.project_id
         where p.key = $1 {status_filter}
         order by f.number asc"
        );
        let mut query = sqlx::query_as::<_, FeatureRow>(&sql).bind(&input.project_key);
        if let Some(status) = input.status {
            query = query.bind(status.as_str());
        }
        let rows = self.fetch_all(query).await.map_err(db::backend)?;
        rows.into_iter().map(FeatureRow::into_record).collect()
    }

    async fn find_by_number(
        &self,
        project_key: &str,
        number: i32,
    ) -> Result<Option<FeatureRecord>, PortError> {
        let sql = format!(
            "select {FEATURE_COLUMNS}
         from project_features f
         join projects p on p.id = f.project_id
         where p.key = $1 and f.number = $2"
        );
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, FeatureRow>(&sql)
                    .bind(project_key)
                    .bind(number),
            )
            .await
            .map_err(db::backend)?;
        row.map(FeatureRow::into_record).transpose()
    }

    async fn lock_by_number(
        &self,
        input: LockFeatureByNumberInput,
    ) -> Result<Option<LockedFeatureRecord>, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, LockedFeatureRow>(
                    "select f.id, f.status
         from project_features f
         join projects p on p.id = f.project_id
         where p.key = $1 and f.number = $2
         for update of f",
                )
                .bind(&input.project_key)
                .bind(input.number),
            )
            .await
            .map_err(db::backend)?;
        row.map(|row| {
            Ok(LockedFeatureRecord {
                id: row.id,
                status: feature_status(row.status)?,
            })
        })
        .transpose()
    }

    async fn update_status(
        &self,
        input: UpdateFeatureStatusInput,
    ) -> Result<FeatureRecord, PortError> {
        let sql = format!(
            "update project_features f
         set status = $2, updated_at = now()
         from projects p
         where f.id = $1 and p.id = f.project_id
         returning {FEATURE_COLUMNS}"
        );
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, FeatureRow>(&sql)
                    .bind(input.id)
                    .bind(input.status.as_str()),
            )
            .await
            .map_err(db::backend)?;
        let Some(row) = row else {
            return Err(db::invariant(format!(
                "feature {} could not be updated",
                input.id
            )));
        };
        row.into_record()
    }
}
