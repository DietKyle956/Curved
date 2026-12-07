//! Directed blocking edges, idempotent in both directions.
//!
//! Mirrors `src/adapters/postgres/repositories/relations.ts`: an add returns
//! true only when the edge was created, a remove true only when it was gone.

use async_trait::async_trait;
use curved_application::ports::{PortError, RelationInput, RelationRepository};

use crate::db::{PgStore, backend};

const ADD_SQL: &str = "insert into issue_relations (blocking_issue_id, blocked_issue_id)
         values ($1, $2)
         on conflict (blocking_issue_id, blocked_issue_id) do nothing
         returning blocking_issue_id";

const REMOVE_SQL: &str = "delete from issue_relations
         where blocking_issue_id = $1 and blocked_issue_id = $2
         returning blocking_issue_id";

#[async_trait]
impl RelationRepository for PgStore {
    async fn add(&self, input: RelationInput) -> Result<bool, PortError> {
        let row = self
            .fetch_row(
                sqlx::query(ADD_SQL)
                    .bind(input.blocking_issue_id)
                    .bind(input.blocked_issue_id),
            )
            .await
            .map_err(backend)?;
        Ok(row.is_some())
    }

    async fn remove(&self, input: RelationInput) -> Result<bool, PortError> {
        let row = self
            .fetch_row(
                sqlx::query(REMOVE_SQL)
                    .bind(input.blocking_issue_id)
                    .bind(input.blocked_issue_id),
            )
            .await
            .map_err(backend)?;
        Ok(row.is_some())
    }
}
