//! WebAuthn challenge storage, ported from
//! `src/adapters/postgres/repositories/passkey-challenges.ts`.
//!
//! Consumption is one atomic delete-and-return statement, so a challenge is
//! usable exactly once even under concurrent ceremonies.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use curved_application::ports::{
    ConsumeWebAuthnChallengeInput, CreateWebAuthnChallengeInput, PortError,
    WebAuthnChallengeRepository,
};

use crate::db::{PgStore, backend};

/// The consumed challenge value.
#[derive(sqlx::FromRow)]
struct ChallengeRow {
    challenge: String,
}

#[async_trait]
impl WebAuthnChallengeRepository for PgStore {
    async fn create(&self, input: CreateWebAuthnChallengeInput) -> Result<(), PortError> {
        self.execute(
            sqlx::query(
                "insert into webauthn_challenges (id, challenge, kind, expires_at)
         values ($1, $2, $3, $4)",
            )
            .bind(input.id)
            .bind(input.challenge)
            .bind(input.kind.as_str())
            .bind(input.expires_at),
        )
        .await
        .map_err(backend)?;
        Ok(())
    }

    async fn consume(
        &self,
        input: ConsumeWebAuthnChallengeInput,
    ) -> Result<Option<String>, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, ChallengeRow>(
                    "delete from webauthn_challenges
         where id = $1 and kind = $2 and expires_at > $3
         returning challenge",
                )
                .bind(input.id)
                .bind(input.kind.as_str())
                .bind(input.now),
            )
            .await
            .map_err(backend)?;
        Ok(row.map(|row| row.challenge))
    }

    async fn delete_expired(&self, now: DateTime<Utc>) -> Result<(), PortError> {
        self.execute(
            sqlx::query("delete from webauthn_challenges where expires_at <= $1").bind(now),
        )
        .await
        .map_err(backend)?;
        Ok(())
    }
}
