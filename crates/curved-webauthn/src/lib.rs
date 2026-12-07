//! WebAuthn adapter for Curved: the `WebAuthnEngine` port implemented over
//! `webauthn-rs`, including option and state JSON handling.
//!
//! Adapter dependencies are adopted from the workspace pin table as their
//! slice lands.

use async_trait::async_trait;
use curved_application::AppError;
use curved_application::ports::{
    AuthenticationOptions, AuthenticationVerification, PasskeyRecord, RegistrationOptions,
    RegistrationVerification, WebAuthnConfig, WebAuthnEngine,
};

/// The aggregate engine for a process with no WebAuthn surface.
///
/// The CLI never runs a registration or authentication ceremony, yet every
/// `Ports` aggregate still exposes a `WebAuthnEngine`. This placeholder lets
/// the CLI build the real PostgreSQL ports without linking a ceremony
/// implementation; any attempt to reach a ceremony is an internal error,
/// because the process was never configured to serve passkeys.
pub struct UnavailableEngine;

#[async_trait]
impl WebAuthnEngine for UnavailableEngine {
    async fn registration_options(
        &self,
        _config: &WebAuthnConfig,
        _exclude: &[PasskeyRecord],
    ) -> Result<RegistrationOptions, AppError> {
        Err(unavailable())
    }

    async fn verify_registration(
        &self,
        _config: &WebAuthnConfig,
        _response: &serde_json::Value,
        _challenge: &str,
    ) -> Result<RegistrationVerification, AppError> {
        Err(unavailable())
    }

    async fn authentication_options(
        &self,
        _config: &WebAuthnConfig,
        _allow: &[PasskeyRecord],
    ) -> Result<AuthenticationOptions, AppError> {
        Err(unavailable())
    }

    async fn verify_authentication(
        &self,
        _config: &WebAuthnConfig,
        _response: &serde_json::Value,
        _challenge: &str,
        _credential: &PasskeyRecord,
    ) -> Result<AuthenticationVerification, AppError> {
        Err(unavailable())
    }
}

/// The internal error every ceremony returns in a process without WebAuthn.
fn unavailable() -> AppError {
    AppError::internal(std::io::Error::other(
        "WebAuthn is not available in this process",
    ))
}
