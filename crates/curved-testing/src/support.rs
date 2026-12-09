//! Deterministic in-process fakes for application ports.
//!
//! The real adapters need a browser and a WebAuthn authenticator, so use-case
//! and HTTP tests drive the ceremony through [`FakeWebAuthn`] instead.

use async_trait::async_trait;
use curved_application::error::AppError;
use curved_application::ports::{
    AuthenticationOptions, AuthenticationVerification, PasskeyRecord, RegistrationOptions,
    RegistrationVerification, WebAuthnConfig, WebAuthnEngine,
};
use curved_domain::{PasskeyDeviceType, ServiceError};
use serde_json::json;
use tokio::sync::Mutex;

/// Credential id returned by the default registration verification.
pub const FAKE_CREDENTIAL_ID: &str = "fake-credential-id";
/// Public key returned by the default registration verification.
pub const FAKE_PUBLIC_KEY: &[u8] = b"fake-public-key";

/// The next-registration default: verified, one on-device credential.
pub fn default_registration() -> RegistrationVerification {
    RegistrationVerification {
        verified: true,
        credential_id: FAKE_CREDENTIAL_ID.to_owned(),
        public_key: FAKE_PUBLIC_KEY.to_vec(),
        counter: 0,
        transports: vec!["internal".to_owned()],
        device_type: PasskeyDeviceType::SingleDevice,
        backed_up: false,
    }
}

/// The next-authentication default: verified against a counter of zero.
pub fn default_authentication() -> AuthenticationVerification {
    AuthenticationVerification {
        verified: true,
        new_counter: 0,
    }
}

/// Mutable ceremony state guarded by the fake's mutex.
#[derive(Debug)]
struct State {
    /// Number of option ceremonies issued so far.
    counter: u64,
    /// One-shot registration result; consumed by the next verification.
    next_registration: Option<RegistrationVerification>,
    /// One-shot authentication result; consumed by the next verification.
    next_authentication: Option<AuthenticationVerification>,
    /// Sticky registration failure, cleared by [`FakeWebAuthn::clear_failures`].
    registration_error: Option<ServiceError>,
    /// Sticky authentication failure, cleared by [`FakeWebAuthn::clear_failures`].
    authentication_error: Option<ServiceError>,
}

impl State {
    fn new() -> Self {
        Self {
            counter: 0,
            next_registration: None,
            next_authentication: None,
            registration_error: None,
            authentication_error: None,
        }
    }
}

/// A [`WebAuthnEngine`] that never talks to a browser.
///
/// Every options call returns `{"challenge":"challenge-<n>"}` with an
/// incrementing deterministic counter, and the matching challenge string.
/// Verification returns the configured one-shot result, else the verified
/// defaults above.
#[derive(Debug)]
pub struct FakeWebAuthn {
    state: Mutex<State>,
}

impl Default for FakeWebAuthn {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeWebAuthn {
    /// A fake with default (verified) results and no forced failures.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State::new()),
        }
    }

    /// Uses `verification` for exactly the next `verify_registration` call.
    pub async fn set_next_registration(&self, verification: RegistrationVerification) {
        self.state.lock().await.next_registration = Some(verification);
    }

    /// Uses `verification` for exactly the next `verify_authentication` call.
    pub async fn set_next_authentication(&self, verification: AuthenticationVerification) {
        self.state.lock().await.next_authentication = Some(verification);
    }

    /// Makes every `verify_registration` call fail with `error` until cleared.
    pub async fn fail_registrations(&self, error: ServiceError) {
        self.state.lock().await.registration_error = Some(error);
    }

    /// Makes every `verify_authentication` call fail with `error` until cleared.
    pub async fn fail_authentications(&self, error: ServiceError) {
        self.state.lock().await.authentication_error = Some(error);
    }

    /// Removes forced failures; one-shot results are left untouched.
    pub async fn clear_failures(&self) {
        let mut state = self.state.lock().await;
        state.registration_error = None;
        state.authentication_error = None;
    }

    /// The challenge string the next options ceremony will produce.
    pub async fn next_challenge(&self) -> String {
        let counter = self.state.lock().await.counter + 1;
        challenge(counter)
    }

    /// Increments the ceremony counter and returns its challenge string.
    async fn issue_challenge(&self) -> String {
        let mut state = self.state.lock().await;
        state.counter += 1;
        challenge(state.counter)
    }
}

/// The deterministic challenge for ceremony number `counter`.
fn challenge(counter: u64) -> String {
    format!("challenge-{counter}")
}

#[async_trait]
impl WebAuthnEngine for FakeWebAuthn {
    async fn registration_options(
        &self,
        _config: &WebAuthnConfig,
        _exclude: &[PasskeyRecord],
    ) -> Result<RegistrationOptions, AppError> {
        let challenge = self.issue_challenge().await;
        Ok(RegistrationOptions {
            options: json!({ "challenge": challenge }),
            challenge,
        })
    }

    async fn verify_registration(
        &self,
        _config: &WebAuthnConfig,
        _response: &serde_json::Value,
        _challenge: &str,
    ) -> Result<RegistrationVerification, AppError> {
        let mut state = self.state.lock().await;
        if let Some(error) = state.registration_error.clone() {
            return Err(AppError::Service(error));
        }
        Ok(state
            .next_registration
            .take()
            .unwrap_or_else(default_registration))
    }

    async fn authentication_options(
        &self,
        _config: &WebAuthnConfig,
        _allow: &[PasskeyRecord],
    ) -> Result<AuthenticationOptions, AppError> {
        let challenge = self.issue_challenge().await;
        Ok(AuthenticationOptions {
            options: json!({ "challenge": challenge, "hints": ["client-device"] }),
            challenge,
        })
    }

    async fn verify_authentication(
        &self,
        _config: &WebAuthnConfig,
        _response: &serde_json::Value,
        _challenge: &str,
        _credential: &PasskeyRecord,
    ) -> Result<AuthenticationVerification, AppError> {
        let mut state = self.state.lock().await;
        if let Some(error) = state.authentication_error.clone() {
            return Err(AppError::Service(error));
        }
        Ok(state
            .next_authentication
            .take()
            .unwrap_or_else(default_authentication))
    }
}

/// Borrows the [`ServiceError`] inside a service-shaped [`AppError`].
///
/// Returns `None` for internal failures, so assertions can distinguish a
/// rejected request from a broken adapter.
pub fn service_error(error: &AppError) -> Option<&ServiceError> {
    match error {
        AppError::Service(error) => Some(error),
        AppError::Internal(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use curved_domain::ErrorCode;

    fn config() -> WebAuthnConfig {
        WebAuthnConfig {
            rp_id: "localhost".to_owned(),
            origins: vec!["http://localhost".to_owned()],
        }
    }

    #[tokio::test]
    async fn options_issue_deterministic_sequential_challenges() {
        let engine = FakeWebAuthn::new();
        let first = engine.registration_options(&config(), &[]).await.unwrap();
        assert_eq!(first.challenge, "challenge-1");
        assert_eq!(first.options, json!({ "challenge": "challenge-1" }));

        let second = engine.authentication_options(&config(), &[]).await.unwrap();
        assert_eq!(second.challenge, "challenge-2");
        assert_eq!(
            second.options,
            json!({ "challenge": "challenge-2", "hints": ["client-device"] })
        );
    }

    #[tokio::test]
    async fn registration_defaults_to_verified() {
        let engine = FakeWebAuthn::new();
        let verification = engine
            .verify_registration(&config(), &json!({}), "challenge-1")
            .await
            .unwrap();
        assert_eq!(verification, default_registration());
    }

    #[tokio::test]
    async fn one_shot_result_is_consumed_then_default_returns() {
        let engine = FakeWebAuthn::new();
        let failing = RegistrationVerification {
            verified: false,
            ..default_registration()
        };
        engine.set_next_registration(failing.clone()).await;
        assert_eq!(
            engine
                .verify_registration(&config(), &json!({}), "challenge-1")
                .await
                .unwrap(),
            failing
        );
        assert_eq!(
            engine
                .verify_registration(&config(), &json!({}), "challenge-1")
                .await
                .unwrap(),
            default_registration()
        );
    }

    #[tokio::test]
    async fn forced_failure_is_a_service_error_until_cleared() {
        let engine = FakeWebAuthn::new();
        let expected = ServiceError::new(ErrorCode::Validation, "rejected");
        engine.fail_registrations(expected.clone()).await;

        let error = engine
            .verify_registration(&config(), &json!({}), "challenge-1")
            .await
            .expect_err("forced failure");
        assert_eq!(service_error(&error), Some(&expected));

        engine.clear_failures().await;
        assert!(
            engine
                .verify_registration(&config(), &json!({}), "challenge-1")
                .await
                .is_ok()
        );
    }
}
