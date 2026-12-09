//! Browser session use cases. Ported from `src/application/sessions.ts`.

use chrono::{DateTime, Duration, Utc};
use curved_domain::{ErrorCode, ServiceError};

use crate::error::AppResult;
use crate::ports::{CreateAuthSessionInput, SessionMethod, Store};
use crate::use_cases::map_port;

/// Browser sessions live for thirty days; the cookie mirrors this.
pub const SESSION_MAX_AGE_SECONDS: i64 = 2_592_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSessionInput {
    pub method: SessionMethod,
    pub credential_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedSession {
    pub cookie_value: String,
    pub expires_at: DateTime<Utc>,
}

/// Starts a server-side session for the human operator and returns the
/// plaintext nonce for the cookie. Only the nonce's hash is persisted, so a
/// database leak cannot be replayed as a cookie.
pub async fn create_session(
    store: &dyn Store,
    input: CreateSessionInput,
) -> AppResult<CreatedSession> {
    let cookie_value = store.tokens().mint_nonce();
    let token_hash = store.tokens().hash(&cookie_value);
    let expires_at = Utc::now() + Duration::seconds(SESSION_MAX_AGE_SECONDS);
    store
        .sessions()
        .delete_expired(Utc::now())
        .await
        .map_err(map_port)?;
    store
        .sessions()
        .create(CreateAuthSessionInput {
            token_hash,
            method: input.method,
            credential_id: input.credential_id,
            expires_at,
        })
        .await
        .map_err(map_port)?;
    Ok(CreatedSession {
        cookie_value,
        expires_at,
    })
}

/// Authenticates a raw session-cookie value. Only a stored, unexpired row
/// authenticates; the hash is the only thing the lookup sees, exactly like the
/// TypeScript cookie path. A missing or expired row is `not_authenticated`
/// with the same message the caller reports.
pub async fn authenticate_session(store: &dyn Store, cookie_value: &str) -> AppResult<()> {
    let token_hash = store.tokens().hash(cookie_value);
    let session = store
        .sessions()
        .find_by_token_hash(&token_hash)
        .await
        .map_err(map_port)?;
    if session.is_none() {
        return Err(
            ServiceError::new(ErrorCode::NotAuthenticated, "authentication required").into(),
        );
    }
    Ok(())
}

/// Ends the session behind a cookie value. A missing cookie is a no-op so
/// logout stays idempotent and touches no repository.
pub async fn delete_session(store: &dyn Store, cookie_value: Option<&str>) -> AppResult<()> {
    let Some(cookie_value) = cookie_value else {
        return Ok(());
    };
    let token_hash = store.tokens().hash(cookie_value);
    store
        .sessions()
        .delete_by_token_hash(&token_hash)
        .await
        .map_err(map_port)
}
