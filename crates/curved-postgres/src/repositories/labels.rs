//! Label replacement: upsert the project's labels, clear the issue's links,
//! then relink the returned ids.
//!
//! Mirrors `src/adapters/postgres/repositories/labels.ts`: three statements,
//! the caller holds the transaction.

use async_trait::async_trait;
use curved_application::ports::{LabelRepository, PortError, ReplaceLabelsInput};
use sqlx::FromRow;

use crate::db::{PgStore, backend};

const UPSERT_LABELS_SQL: &str = "insert into labels (project_id, name)
         select $1, name from unnest($2::text[]) as name
         on conflict (project_id, name) do update set name = excluded.name
         returning id";

const DELETE_LINKS_SQL: &str = "delete from issue_labels where issue_id = $1";

const INSERT_LINKS_SQL: &str = "insert into issue_labels (issue_id, label_id)
         select $1, id from unnest($2::int[]) as id";

#[derive(Debug, FromRow)]
struct LabelIdRow {
    id: i32,
}

#[async_trait]
impl LabelRepository for PgStore {
    async fn replace(&self, input: ReplaceLabelsInput) -> Result<(), PortError> {
        let label_ids = self
            .fetch_all(
                sqlx::query_as::<_, LabelIdRow>(UPSERT_LABELS_SQL)
                    .bind(input.project_id)
                    .bind(input.names.as_slice()),
            )
            .await
            .map_err(backend)?;

        self.execute(sqlx::query(DELETE_LINKS_SQL).bind(input.issue_id))
            .await
            .map_err(backend)?;

        let ids: Vec<i32> = label_ids.into_iter().map(|row| row.id).collect();
        self.execute(
            sqlx::query(INSERT_LINKS_SQL)
                .bind(input.issue_id)
                .bind(ids.as_slice()),
        )
        .await
        .map_err(backend)?;
        Ok(())
    }
}
