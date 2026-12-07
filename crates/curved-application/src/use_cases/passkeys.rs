//! Passkey use cases. Ported from `src/application/passkeys.ts`.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use curved_domain::{ErrorCode, PasskeySummary, ServiceError, validate_passkey_nickname};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::ports::{
    AuthenticationVerification, ConsumeWebAuthnChallengeInput, CreatePasskeyInput,
    CreateWebAuthnChallengeInput, PasskeyRecord, Ports, RegistrationVerification, Store,
    WebAuthnChallengeKind, WebAuthnConfig,
};
use crate::use_cases::map_port;
use crate::use_cases::sessions::{CreateSessionInput, CreatedSession, create_session};

/// Relying-party display name presented by the authenticator.
pub const PASSKEY_RP_NAME: &str = "Curved";
/// WebAuthn user handle name.
pub const PASSKEY_USER_NAME: &str = "curved";
/// WebAuthn user display name.
pub const PASSKEY_USER_DISPLAY_NAME: &str = "Curved human";
/// Challenge lifetime, in milliseconds.
pub const PASSKEY_CHALLENGE_TTL_MS: i64 = 300_000;

fn validation(message: &str) -> AppError {
    AppError::Service(ServiceError::new(ErrorCode::Validation, message))
}

fn not_authenticated(message: &str) -> AppError {
    AppError::Service(ServiceError::new(ErrorCode::NotAuthenticated, message))
}

fn iso(timestamp: DateTime<Utc>) -> String {
    timestamp.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Strips the verification material; only what a client may see leaks out.
pub fn to_passkey_summary(record: &PasskeyRecord, rp_id: &str) -> PasskeySummary {
    PasskeySummary {
        id: record.id.clone(),
        nickname: record.nickname.clone(),
        device_type: record.device_type,
        backed_up: record.backed_up,
        rp_id: record.rp_id.clone(),
        usable: record.rp_id.as_deref() == Some(rp_id),
        created_at: iso(record.created_at),
        last_used_at: record.last_used_at.map(iso),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasskeysAvailable {
    pub available: bool,
    pub other_domain: i64,
}

/// Reports whether this domain has a usable passkey, plus how many stored
/// credentials belong elsewhere (or predate RP ID tracking) so the UI can
/// explain why sign-in needs a fresh registration.
pub async fn passkeys_available(store: &dyn Store, rp_id: &str) -> AppResult<PasskeysAvailable> {
    let usable = store
        .passkeys()
        .count_for_rp_id(rp_id)
        .await
        .map_err(map_port)?;
    let total = store.passkeys().count().await.map_err(map_port)?;
    Ok(PasskeysAvailable {
        available: usable > 0,
        other_domain: total - usable,
    })
}

pub async fn list_passkeys(store: &dyn Store, rp_id: &str) -> AppResult<Vec<PasskeySummary>> {
    let records = store.passkeys().list().await.map_err(map_port)?;
    Ok(records
        .iter()
        .map(|record| to_passkey_summary(record, rp_id))
        .collect())
}

fn extend_expiry(now: DateTime<Utc>) -> DateTime<Utc> {
    now + Duration::milliseconds(PASSKEY_CHALLENGE_TTL_MS)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyRegistrationStart {
    pub challenge_id: String,
    pub options: Value,
}

pub async fn start_passkey_registration(
    ports: &dyn Ports,
    config: &WebAuthnConfig,
) -> AppResult<PasskeyRegistrationStart> {
    let now = Utc::now();
    let store = ports.reader();
    store
        .challenges()
        .delete_expired(now)
        .await
        .map_err(map_port)?;
    let passkeys = store.passkeys().list().await.map_err(map_port)?;
    let exclude: Vec<PasskeyRecord> = passkeys
        .into_iter()
        .filter(|record| record.rp_id.as_deref() == Some(config.rp_id.as_str()))
        .collect();
    let generated = ports
        .webauthn()
        .registration_options(config, &exclude)
        .await?;
    let challenge_id = store.tokens().mint_nonce();
    store
        .challenges()
        .create(CreateWebAuthnChallengeInput {
            id: challenge_id.clone(),
            challenge: generated.challenge,
            kind: WebAuthnChallengeKind::Registration,
            expires_at: extend_expiry(now),
        })
        .await
        .map_err(map_port)?;
    Ok(PasskeyRegistrationStart {
        challenge_id,
        options: generated.options,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishPasskeyRegistrationInput {
    pub challenge_id: String,
    pub nickname: String,
    pub response: Value,
}

pub async fn finish_passkey_registration(
    ports: &dyn Ports,
    config: &WebAuthnConfig,
    input: FinishPasskeyRegistrationInput,
) -> AppResult<PasskeySummary> {
    let now = Utc::now();
    let store = ports.reader();
    let challenge = store
        .challenges()
        .consume(ConsumeWebAuthnChallengeInput {
            id: input.challenge_id,
            kind: WebAuthnChallengeKind::Registration,
            now,
        })
        .await
        .map_err(map_port)?;
    let Some(challenge) = challenge else {
        return Err(validation(
            "passkey registration challenge is missing or expired",
        ));
    };
    let nickname = validate_passkey_nickname(&input.nickname)?;
    let verification: RegistrationVerification = ports
        .webauthn()
        .verify_registration(config, &input.response, &challenge)
        .await?;
    if !verification.verified {
        return Err(validation("passkey registration could not be verified"));
    }
    let record = store
        .passkeys()
        .create(CreatePasskeyInput {
            id: verification.credential_id,
            public_key: verification.public_key,
            counter: verification.counter,
            transports: verification.transports,
            device_type: verification.device_type,
            backed_up: verification.backed_up,
            nickname,
            rp_id: config.rp_id.clone(),
        })
        .await
        .map_err(map_port)?;
    Ok(to_passkey_summary(&record, &config.rp_id))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyLoginStart {
    pub challenge_id: String,
    pub options: Value,
}

pub async fn start_passkey_login(
    ports: &dyn Ports,
    config: &WebAuthnConfig,
) -> AppResult<PasskeyLoginStart> {
    let now = Utc::now();
    let store = ports.reader();
    store
        .challenges()
        .delete_expired(now)
        .await
        .map_err(map_port)?;
    let passkeys = store
        .passkeys()
        .list_for_rp_id(&config.rp_id)
        .await
        .map_err(map_port)?;
    if passkeys.is_empty() {
        return Err(validation("no passkey is registered for this domain"));
    }
    let generated = ports
        .webauthn()
        .authentication_options(config, &passkeys)
        .await?;
    let mut options = generated.options;
    match &mut options {
        Value::Object(map) => {
            map.insert("hints".to_owned(), json!(["client-device"]));
        }
        _ => {
            options = json!({ "hints": ["client-device"] });
        }
    }
    let challenge_id = store.tokens().mint_nonce();
    store
        .challenges()
        .create(CreateWebAuthnChallengeInput {
            id: challenge_id.clone(),
            challenge: generated.challenge,
            kind: WebAuthnChallengeKind::Authentication,
            expires_at: extend_expiry(now),
        })
        .await
        .map_err(map_port)?;
    Ok(PasskeyLoginStart {
        challenge_id,
        options,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishPasskeyLoginInput {
    pub challenge_id: String,
    pub response: Value,
}

pub async fn finish_passkey_login(
    ports: &dyn Ports,
    config: &WebAuthnConfig,
    input: FinishPasskeyLoginInput,
) -> AppResult<CreatedSession> {
    let now = Utc::now();
    let store = ports.reader();
    let challenge = store
        .challenges()
        .consume(ConsumeWebAuthnChallengeInput {
            id: input.challenge_id,
            kind: WebAuthnChallengeKind::Authentication,
            now,
        })
        .await
        .map_err(map_port)?;
    let Some(challenge) = challenge else {
        return Err(not_authenticated(
            "passkey sign-in challenge is missing or expired",
        ));
    };
    let id = input.response.get("id").and_then(Value::as_str);
    let Some(id) = id.filter(|id| !id.is_empty()) else {
        return Err(not_authenticated("passkey sign-in failed"));
    };
    let record = store.passkeys().find_by_id(id).await.map_err(map_port)?;
    let Some(record) = record else {
        return Err(not_authenticated("passkey sign-in failed"));
    };
    if record.rp_id.as_deref() != Some(config.rp_id.as_str()) {
        return Err(not_authenticated("passkey sign-in failed"));
    }
    let verification: AuthenticationVerification = ports
        .webauthn()
        .verify_authentication(config, &input.response, &challenge, &record)
        .await?;
    if !verification.verified {
        return Err(not_authenticated("passkey sign-in failed"));
    }
    store
        .passkeys()
        .update_counter(&record.id, verification.new_counter)
        .await
        .map_err(map_port)?;
    create_session(
        store.as_ref(),
        CreateSessionInput {
            method: crate::ports::SessionMethod::Passkey,
            credential_id: Some(record.id),
        },
    )
    .await
}

pub async fn delete_passkey(store: &dyn Store, id: &str) -> AppResult<()> {
    let deleted = store.passkeys().delete(id).await.map_err(map_port)?;
    if !deleted {
        return Err(AppError::Service(ServiceError::new(
            ErrorCode::NotFound,
            "passkey not found",
        )));
    }
    Ok(())
}
