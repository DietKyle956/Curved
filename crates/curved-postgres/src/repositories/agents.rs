//! Agent identities and the per-agent claim advisory lock.
//!
//! Ports `src/adapters/postgres/repositories/agents.ts`: unique name/token
//! hash rows, JS-trimmed name lookup, and `pg_advisory_xact_lock(727275,
//! hashtext($1))` around a claim.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use curved_application::ports::{AgentRepository, CreateAgentRecordInput, PortError};
use curved_domain::{Agent, js_trim};
use sqlx::FromRow;

use crate::db::{self, PgStore};

#[derive(Debug, FromRow)]
struct AgentRow {
    id: i32,
    name: String,
    created_at: DateTime<Utc>,
}

/// JS `toISOString()`: millisecond precision, UTC `Z`.
fn iso(timestamp: DateTime<Utc>) -> String {
    timestamp.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl AgentRow {
    fn into_agent(self) -> Agent {
        Agent {
            id: self.id,
            name: self.name,
            created_at: iso(self.created_at),
        }
    }
}

#[async_trait]
impl AgentRepository for PgStore {
    async fn create(&self, input: CreateAgentRecordInput) -> Result<Agent, PortError> {
        let sql = "insert into agents (name, token_hash)
       values ($1, $2)
       returning id, name, created_at";
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, AgentRow>(sql)
                    .bind(&input.name)
                    .bind(&input.token_hash),
            )
            .await
            .map_err(|error| {
                db::duplicate(error, format!("agent \"{}\" already exists", input.name))
            })?;
        let Some(row) = row else {
            return Err(db::invariant("agent insert returned no row"));
        };
        Ok(row.into_agent())
    }

    async fn find_by_token_hash(&self, token_hash: &str) -> Result<Option<Agent>, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, AgentRow>(
                    "select id, name, created_at
       from agents
       where token_hash = $1",
                )
                .bind(token_hash),
            )
            .await
            .map_err(db::backend)?;
        Ok(row.map(AgentRow::into_agent))
    }

    async fn find_by_name(&self, name: &str) -> Result<Option<Agent>, PortError> {
        let trimmed = js_trim(name);
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, AgentRow>(
                    "select id, name, created_at
       from agents
       where name = $1",
                )
                .bind(trimmed),
            )
            .await
            .map_err(db::backend)?;
        Ok(row.map(AgentRow::into_agent))
    }

    async fn acquire_claim_lock(&self, name: &str) -> Result<(), PortError> {
        let trimmed = js_trim(name);
        self.execute(
            sqlx::query("select pg_advisory_xact_lock(727275, hashtext($1))").bind(trimmed),
        )
        .await
        .map_err(db::backend)?;
        Ok(())
    }
}
