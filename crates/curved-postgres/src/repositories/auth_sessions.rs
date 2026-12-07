//! Browser session storage, ported from
//! `src/adapters/postgres/repositories/auth-sessions.ts`.
//!
//! Only the token hash is persisted. Lookups never return expired rows; expiry
//! cleanup takes an explicit clock so callers stay in control of `now()`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use curved_application::ports::{
    AuthSessionRecord, AuthSessionRepository, CreateAuthSessionInput, PortError, SessionMethod,
};

use crate::db::{PgStore, backend, invariant};

/// A decoded `auth_sessions` row.
#[derive(sqlx::FromRow)]
struct AuthSessionRow {
    token_hash: String,
    method: String,
    credential_id: Option<String>,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

impl AuthSessionRow {
    fn into_record(self) -> Result<AuthSessionRecord, PortError> {
        let method = SessionMethod::parse(&self.method)
            .ok_or_else(|| invariant(format!("unknown auth session method {:?}", self.method)))?;
        Ok(AuthSessionRecord {
            token_hash: self.token_hash,
            method,
            credential_id: self.credential_id,
            created_at: self.created_at,
            expires_at: self.expires_at,
        })
    }
}

#[async_trait]
impl AuthSessionRepository for PgStore {
    async fn create(&self, input: CreateAuthSessionInput) -> Result<AuthSessionRecord, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, AuthSessionRow>(
                    "insert into auth_sessions (token_hash, method, credential_id, expires_at)
         values ($1, $2, $3, $4)
         returning token_hash, method, credential_id, created_at, expires_at",
                )
                .bind(input.token_hash)
                .bind(input.method.as_str())
                .bind(input.credential_id)
                .bind(input.expires_at),
            )
            .await
            .map_err(backend)?;
        let row = row.ok_or_else(|| invariant("auth session insert returned no row"))?;
        row.into_record()
    }

    async fn find_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<AuthSessionRecord>, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, AuthSessionRow>(
                    "select token_hash, method, credential_id, created_at, expires_at
         from auth_sessions
         where token_hash = $1 and expires_at > now()",
                )
                .bind(token_hash),
            )
            .await
            .map_err(backend)?;
        row.map(AuthSessionRow::into_record).transpose()
    }

    async fn delete_by_token_hash(&self, token_hash: &str) -> Result<(), PortError> {
        self.execute(
            sqlx::query("delete from auth_sessions where token_hash = $1").bind(token_hash),
        )
        .await
        .map_err(backend)?;
        Ok(())
    }

    async fn delete_expired(&self, now: DateTime<Utc>) -> Result<(), PortError> {
        self.execute(sqlx::query("delete from auth_sessions where expires_at <= $1").bind(now))
            .await
            .map_err(backend)?;
        Ok(())
    }
}
