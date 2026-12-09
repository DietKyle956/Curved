//! WebAuthn adapter for Curved: the `WebAuthnEngine` port implemented as a
//! stateless verifier.
//!
//! The engine deliberately persists no ceremony state. Options carry only a
//! freshly generated challenge, and every response is checked against the
//! relying-party configuration plus the stored credential. This matches the
//! Node oracle, which calls `@simplewebauthn/server` on each request.
//!
//! `webauthn-rs` was rejected for three concrete reasons: it requires a
//! `Uuid` user handle (the frozen contract sends `Y3VydmVkLWh1bWFu`), it
//! hardcodes `requireResidentKey(false)` while the golden options require a
//! resident credential, and its serialized ceremony state (particularly
//! `AuthenticationState`, which embeds every allowed credential) cannot fit
//! the frozen 1024-character `webauthn_challenges.challenge` column. Options
//! are therefore generated directly to match the Node JSON exactly, and
//! responses are verified with the WebAuthn L2 checks the oracle relies on,
//! using `ed25519-dalek`, `p256`, and `rsa` for signatures and `ciborium` for
//! CBOR.
//!
//! Attestation support is deliberately narrow: registration options request
//! `attestation: "none"`, so the verifier accepts the `none` format and packed
//! self-attestation (`packed` with a `sig` and no `x5c` certificate chain).
//! Every other format is rejected.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ciborium::value::Value as CborValue;
use curved_application::AppError;
use curved_application::ports::{
    AuthenticationOptions, AuthenticationVerification, PasskeyRecord, RegistrationOptions,
    RegistrationVerification, WebAuthnConfig, WebAuthnEngine,
};
use curved_domain::PasskeyDeviceType;
use ed25519_dalek::Verifier as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Relying-party display name presented by the authenticator.
const RP_NAME: &str = "Curved";
/// WebAuthn user handle name.
const USER_NAME: &str = "curved";
/// WebAuthn user display name.
const USER_DISPLAY_NAME: &str = "Curved human";
/// Base64url of `curved-human`, the frozen user handle the oracle sends.
const USER_ID: &str = "Y3VydmVkLWh1bWFu";

/// The real WebAuthn engine. It is stateless: every method derives everything
/// it needs from the relying-party configuration, the supplied records, and
/// the response under verification.
pub struct Engine;

#[async_trait::async_trait]
impl WebAuthnEngine for Engine {
    async fn registration_options(
        &self,
        config: &WebAuthnConfig,
        exclude: &[PasskeyRecord],
    ) -> Result<RegistrationOptions, AppError> {
        let challenge = random_challenge()?;
        let exclude_credentials: Vec<Value> = exclude
            .iter()
            .filter(|record| record.rp_id.as_deref() == Some(config.rp_id.as_str()))
            .map(|record| {
                json!({
                    "id": record.id.trim_end_matches('='),
                    "transports": record.transports,
                    "type": "public-key",
                })
            })
            .collect();
        let options = json!({
            "challenge": challenge,
            "rp": {
                "name": RP_NAME,
                "id": config.rp_id,
            },
            "user": {
                "id": USER_ID,
                "name": USER_NAME,
                "displayName": USER_DISPLAY_NAME,
            },
            "pubKeyCredParams": [
                { "alg": -48, "type": "public-key" },
                { "alg": -8, "type": "public-key" },
                { "alg": -7, "type": "public-key" },
                { "alg": -257, "type": "public-key" },
            ],
            "timeout": 60_000,
            "attestation": "none",
            "excludeCredentials": exclude_credentials,
            "authenticatorSelection": {
                "residentKey": "required",
                "userVerification": "required",
                "requireResidentKey": true,
            },
            "extensions": {
                "credProps": true,
            },
            "hints": [],
        });
        Ok(RegistrationOptions { options, challenge })
    }

    async fn verify_registration(
        &self,
        config: &WebAuthnConfig,
        response: &Value,
        challenge: &str,
    ) -> Result<RegistrationVerification, AppError> {
        // Every failure below is a rejected ceremony, not an internal error:
        // the use case turns `verified: false` into the oracle's message.
        Ok(registration(config, response, challenge).unwrap_or_else(rejected))
    }

    async fn authentication_options(
        &self,
        config: &WebAuthnConfig,
        allow: &[PasskeyRecord],
    ) -> Result<AuthenticationOptions, AppError> {
        let challenge = random_challenge()?;
        let allow_credentials: Vec<Value> = allow
            .iter()
            .map(|record| {
                json!({
                    "id": record.id.trim_end_matches('='),
                    "transports": record.transports,
                    "type": "public-key",
                })
            })
            .collect();
        let options = json!({
            "rpId": config.rp_id,
            "challenge": challenge,
            "allowCredentials": allow_credentials,
            "timeout": 60_000,
            "userVerification": "required",
            "hints": ["client-device"],
        });
        Ok(AuthenticationOptions { options, challenge })
    }

    async fn verify_authentication(
        &self,
        config: &WebAuthnConfig,
        response: &Value,
        challenge: &str,
        credential: &PasskeyRecord,
    ) -> Result<AuthenticationVerification, AppError> {
        Ok(
            authentication(config, response, challenge, credential).unwrap_or(
                AuthenticationVerification {
                    verified: false,
                    new_counter: credential.counter,
                },
            ),
        )
    }
}

/// The aggregate engine for a process with no WebAuthn surface.
///
/// The CLI never runs a registration or authentication ceremony, yet every
/// `Ports` aggregate still exposes a `WebAuthnEngine`. This placeholder lets
/// the CLI build the real PostgreSQL ports without linking a ceremony
/// implementation; any attempt to reach a ceremony is an internal error,
/// because the process was never configured to serve passkeys.
pub struct UnavailableEngine;

#[async_trait::async_trait]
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
        _response: &Value,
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
        _response: &Value,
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

/// The neutral registration result for any rejected ceremony.
fn rejected() -> RegistrationVerification {
    RegistrationVerification {
        verified: false,
        credential_id: String::new(),
        public_key: Vec::new(),
        counter: 0,
        transports: Vec::new(),
        device_type: PasskeyDeviceType::SingleDevice,
        backed_up: false,
    }
}

/// 32 random bytes, base64url without padding, matching the oracle's
/// `generateChallenge`.
fn random_challenge() -> Result<String, AppError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| AppError::internal(std::io::Error::other(error.to_string())))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes.as_slice()))
}

// ---------------------------------------------------------------------------
// Shared verification helpers
// ---------------------------------------------------------------------------

/// Decodes base64url, tolerating optional padding like the oracle's helper.
fn decode_base64url(raw: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(raw.trim_end_matches('=')).ok()
}

/// Decodes one CBOR item from `bytes` and re-encodes it. Returns both the
/// value and the canonical re-encoding, matching the oracle's decode/encode
/// step that determines how far the authenticator-data pointer advances.
fn decode_cbor(bytes: &[u8]) -> Option<(CborValue, Vec<u8>)> {
    let value: CborValue = ciborium::de::from_reader(bytes).ok()?;
    let mut encoded = Vec::new();
    ciborium::ser::into_writer(&value, &mut encoded).ok()?;
    Some((value, encoded))
}

fn cbor_map(value: &CborValue) -> Option<&[(CborValue, CborValue)]> {
    match value {
        CborValue::Map(entries) => Some(entries),
        _ => None,
    }
}

fn cbor_integer(value: &CborValue) -> Option<i128> {
    match value {
        CborValue::Integer(number) => Some(i128::from(*number)),
        _ => None,
    }
}

fn cbor_bytes(value: &CborValue) -> Option<&[u8]> {
    match value {
        CborValue::Bytes(bytes) => Some(bytes),
        _ => None,
    }
}

fn cbor_text(value: &CborValue) -> Option<&str> {
    match value {
        CborValue::Text(text) => Some(text),
        _ => None,
    }
}

fn map_integer(entries: &[(CborValue, CborValue)], key: i64) -> Option<&CborValue> {
    entries
        .iter()
        .find(|(candidate, _)| cbor_integer(candidate) == Some(i128::from(key)))
        .map(|(_, value)| value)
}

fn map_text<'a>(entries: &'a [(CborValue, CborValue)], key: &str) -> Option<&'a CborValue> {
    entries
        .iter()
        .find(|(candidate, _)| cbor_text(candidate) == Some(key))
        .map(|(_, value)| value)
}

fn map_has(entries: &[(CborValue, CborValue)], key: &str) -> bool {
    entries
        .iter()
        .any(|(candidate, _)| cbor_text(candidate) == Some(key))
}

// ---------------------------------------------------------------------------
// Client data
// ---------------------------------------------------------------------------

/// A decoded and shape-checked `clientDataJSON`, keeping the raw bytes for the
/// signature base.
struct ClientData {
    json: Value,
    raw: Vec<u8>,
}

impl ClientData {
    fn decode(encoded: &str) -> Option<Self> {
        let raw = decode_base64url(encoded)?;
        let json: Value = serde_json::from_slice(&raw).ok()?;
        if !json.is_object() {
            return None;
        }
        Some(Self { json, raw })
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.json.get(key).and_then(Value::as_str)
    }
}

/// Checks the assertions both ceremonies share, plus the token binding rules
/// the oracle applies. `token_statuses` differs because the oracle's
/// registration and authentication paths spell `notSupported` differently.
fn check_client_data(
    client: &ClientData,
    expected_type: &str,
    challenge: &str,
    config: &WebAuthnConfig,
    token_statuses: &[&str],
) -> bool {
    if client.text("type") != Some(expected_type) {
        return false;
    }
    if client.text("challenge") != Some(challenge) {
        return false;
    }
    let Some(origin) = client.text("origin") else {
        return false;
    };
    if !config.origins.iter().any(|expected| expected == origin) {
        return false;
    }
    match client.json.get("tokenBinding") {
        None | Some(Value::Null) => {}
        Some(Value::Object(binding)) => {
            let status = binding.get("status").and_then(Value::as_str);
            if !status.is_some_and(|status| token_statuses.contains(&status)) {
                return false;
            }
        }
        Some(_) => return false,
    }
    true
}

/// The oracle rejects any truthy `topOrigin`: a cross-origin assertion is not
/// supported (no `expectedTopOrigin`), and `topOrigin` without `crossOrigin`
/// is a browser violation.
fn check_top_origin(client: &ClientData) -> bool {
    match client.json.get("topOrigin") {
        None | Some(Value::Null) => true,
        Some(Value::String(origin)) => origin.is_empty(),
        Some(_) => false,
    }
}

// ---------------------------------------------------------------------------
// Authenticator data
// ---------------------------------------------------------------------------

struct ParsedAuthData {
    rp_id_hash: Vec<u8>,
    flags: u8,
    counter: u32,
    credential_id: Option<Vec<u8>>,
    credential_key: Option<CoseKey>,
    credential_key_bytes: Option<Vec<u8>>,
}

impl ParsedAuthData {
    fn user_present(&self) -> bool {
        self.flags & 0x01 != 0
    }

    fn user_verified(&self) -> bool {
        self.flags & 0x04 != 0
    }
}

fn parse_auth_data(bytes: &[u8], require_credential: bool) -> Option<ParsedAuthData> {
    if bytes.len() < 37 {
        return None;
    }
    let rp_id_hash = bytes[0..32].to_vec();
    let flags = bytes[32];
    let counter = u32::from_be_bytes(bytes[33..37].try_into().ok()?);
    let mut pointer = 37;
    let mut credential_id = None;
    let mut credential_key = None;
    let mut credential_key_bytes = None;

    if flags & 0x40 != 0 {
        // AAGUID (16 bytes) then a big-endian credential id length.
        if pointer + 18 > bytes.len() {
            return None;
        }
        pointer += 16;
        let id_length = u16::from_be_bytes([bytes[pointer], bytes[pointer + 1]]) as usize;
        pointer += 2;
        let id_end = pointer.checked_add(id_length)?;
        if id_end > bytes.len() {
            return None;
        }
        credential_id = Some(bytes[pointer..id_end].to_vec());
        pointer = id_end;

        let (value, encoded) = decode_cbor(&bytes[pointer..])?;
        // Authentication assertions may carry an attested credential; only a
        // registration needs the key to verify the attestation statement.
        if require_credential {
            credential_key = Some(CoseKey::parse(&value)?);
            credential_key_bytes = Some(encoded.clone());
        }
        pointer = pointer.checked_add(encoded.len())?;
        if pointer > bytes.len() {
            return None;
        }
    } else if require_credential {
        return None;
    }

    if flags & 0x80 != 0 {
        let (_, encoded) = decode_cbor(&bytes[pointer..])?;
        pointer = pointer.checked_add(encoded.len())?;
        if pointer > bytes.len() {
            return None;
        }
    }

    if pointer != bytes.len() {
        return None;
    }

    Some(ParsedAuthData {
        rp_id_hash,
        flags,
        counter,
        credential_id,
        credential_key,
        credential_key_bytes,
    })
}

fn rp_id_hash_matches(rp_id_hash: &[u8], rp_id: &str) -> bool {
    let expected = Sha256::digest(rp_id.as_bytes());
    expected.as_slice() == rp_id_hash
}

// ---------------------------------------------------------------------------
// COSE keys and signatures
// ---------------------------------------------------------------------------

enum CoseKeyKind {
    Ed25519(Vec<u8>),
    Es256(Vec<u8>, Vec<u8>),
    Rs256(Vec<u8>, Vec<u8>),
    MlDsa44(Vec<u8>),
}

struct CoseKey {
    kind: CoseKeyKind,
    alg: i64,
}

impl CoseKey {
    /// Parses the four algorithms the oracle advertises: EdDSA (-8), ES256
    /// (-7), RS256 (-257), and ML-DSA-44 (-48, added by `@simplewebauthn`
    /// for PQC and chosen first by newer authenticators).
    fn parse(value: &CborValue) -> Option<Self> {
        let entries = cbor_map(value)?;
        let alg = i64::try_from(cbor_integer(map_integer(entries, 3)?)?).ok()?;
        let kty = cbor_integer(map_integer(entries, 1)?)?;
        let kind = match alg {
            -8 => {
                if kty != 1 || cbor_integer(map_integer(entries, -1)?)? != 6 {
                    return None;
                }
                let x = cbor_bytes(map_integer(entries, -2)?)?.to_vec();
                if x.len() != 32 {
                    return None;
                }
                CoseKeyKind::Ed25519(x)
            }
            -7 => {
                if kty != 2 || cbor_integer(map_integer(entries, -1)?)? != 1 {
                    return None;
                }
                let x = cbor_bytes(map_integer(entries, -2)?)?.to_vec();
                let y = cbor_bytes(map_integer(entries, -3)?)?.to_vec();
                if x.len() != 32 || y.len() != 32 {
                    return None;
                }
                CoseKeyKind::Es256(x, y)
            }
            -257 => {
                if kty != 3 {
                    return None;
                }
                let n = cbor_bytes(map_integer(entries, -1)?)?.to_vec();
                let e = cbor_bytes(map_integer(entries, -2)?)?.to_vec();
                if n.is_empty() || e.is_empty() {
                    return None;
                }
                CoseKeyKind::Rs256(n, e)
            }
            -48 => {
                if kty != 7 {
                    return None;
                }
                let public_key = cbor_bytes(map_integer(entries, -1)?)?.to_vec();
                if public_key.is_empty() {
                    return None;
                }
                CoseKeyKind::MlDsa44(public_key)
            }
            _ => return None,
        };
        Some(Self { kind, alg })
    }
}

/// Verifies a signature over `data` with the credential key. Signature
/// failures are ordinary verification failures, never internal errors.
fn verify_signature(key: &CoseKey, signature: &[u8], data: &[u8]) -> bool {
    match &key.kind {
        CoseKeyKind::Ed25519(x) => {
            let Ok(public_key_bytes) = <[u8; 32]>::try_from(x.as_slice()) else {
                return false;
            };
            let Ok(public_key) = ed25519_dalek::VerifyingKey::from_bytes(&public_key_bytes) else {
                return false;
            };
            let Ok(signature) = ed25519_dalek::Signature::from_slice(signature) else {
                return false;
            };
            public_key.verify(data, &signature).is_ok()
        }
        CoseKeyKind::Es256(x, y) => {
            let mut public_key = [0u8; 65];
            public_key[0] = 0x04;
            public_key[1..33].copy_from_slice(x);
            public_key[33..].copy_from_slice(y);
            let Ok(public_key) = p256::ecdsa::VerifyingKey::from_sec1_bytes(&public_key) else {
                return false;
            };
            let Ok(signature) = p256::ecdsa::Signature::from_der(signature) else {
                return false;
            };
            public_key.verify(data, &signature).is_ok()
        }
        CoseKeyKind::Rs256(n, e) => {
            let Ok(public_key) = rsa::RsaPublicKey::new(
                rsa::BigUint::from_bytes_be(n),
                rsa::BigUint::from_bytes_be(e),
            ) else {
                return false;
            };
            let public_key = rsa::pkcs1v15::VerifyingKey::<Sha256>::new(public_key);
            let Ok(signature) = rsa::pkcs1v15::Signature::try_from(signature) else {
                return false;
            };
            public_key.verify(data, &signature).is_ok()
        }
        CoseKeyKind::MlDsa44(public_key) => {
            use ml_dsa::{KeyInit as _, MlDsa44, Verifier as _};
            type Encoded = ml_dsa::EncodedVerifyingKey<MlDsa44>;
            let Ok(encoded) = Encoded::try_from(public_key.as_slice()) else {
                return false;
            };
            let key = ml_dsa::VerifyingKey::<MlDsa44>::new(&encoded);
            let Ok(signature) = ml_dsa::Signature::<MlDsa44>::try_from(signature) else {
                return false;
            };
            key.verify(data, &signature).is_ok()
        }
    }
}

// ---------------------------------------------------------------------------
// Ceremony verification
// ---------------------------------------------------------------------------

/// Verifies a registration response. `None` means the ceremony is rejected;
/// no internal error is possible because every step is a pure check.
fn registration(
    config: &WebAuthnConfig,
    response: &Value,
    challenge: &str,
) -> Option<RegistrationVerification> {
    let id = response
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    if id != response.get("rawId").and_then(Value::as_str)? {
        return None;
    }
    if response.get("type").and_then(Value::as_str) != Some("public-key") {
        return None;
    }

    let attestation_response = response.get("response")?;
    let client_data = ClientData::decode(attestation_response.get("clientDataJSON")?.as_str()?)?;
    if !check_client_data(
        &client_data,
        "webauthn.create",
        challenge,
        config,
        &["present", "supported", "not-supported"],
    ) {
        return None;
    }

    let attestation_bytes =
        decode_base64url(attestation_response.get("attestationObject")?.as_str()?)?;
    let attestation: CborValue = ciborium::de::from_reader(attestation_bytes.as_slice()).ok()?;
    let entries = cbor_map(&attestation)?;
    let format = cbor_text(map_text(entries, "fmt")?)?;
    let att_stmt = map_text(entries, "attStmt")?;
    let auth_data_bytes = cbor_bytes(map_text(entries, "authData")?)?;

    let parsed = parse_auth_data(auth_data_bytes, true)?;
    if !rp_id_hash_matches(&parsed.rp_id_hash, &config.rp_id) {
        return None;
    }
    if !parsed.user_present() || !parsed.user_verified() {
        return None;
    }
    let credential_id = parsed.credential_id.as_deref()?;
    let key = parsed.credential_key.as_ref()?;
    let public_key = parsed.credential_key_bytes.clone()?;

    match format {
        "none" => {
            if !cbor_map(att_stmt).is_some_and(|entries| entries.is_empty()) {
                return None;
            }
        }
        "packed" => {
            let statement = cbor_map(att_stmt)?;
            // Only packed self-attestation is supported; full attestation
            // chains (x5c) are not part of this deployment.
            if map_has(statement, "x5c") || map_has(statement, "ecdaaKeyId") {
                return None;
            }
            let signature = cbor_bytes(map_text(statement, "sig")?)?;
            let alg = i64::try_from(cbor_integer(map_text(statement, "alg")?)?).ok()?;
            if alg != key.alg {
                return None;
            }
            let mut signed = auth_data_bytes.to_vec();
            signed.extend_from_slice(&Sha256::digest(&client_data.raw));
            if !verify_signature(key, signature, &signed) {
                return None;
            }
        }
        _ => return None,
    }

    let be = parsed.flags & 0x08 != 0;
    let bs = parsed.flags & 0x10 != 0;
    if !be && bs {
        return None;
    }
    let device_type = if be {
        PasskeyDeviceType::MultiDevice
    } else {
        PasskeyDeviceType::SingleDevice
    };

    let transports = match attestation_response.get("transports") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
        Some(_) => return None,
    };

    Some(RegistrationVerification {
        verified: true,
        credential_id: URL_SAFE_NO_PAD.encode(credential_id),
        public_key,
        counter: i64::from(parsed.counter),
        transports,
        device_type,
        backed_up: bs,
    })
}

/// Verifies an authentication assertion. `None` means the ceremony is
/// rejected for any reason, matching the oracle's single failure path.
fn authentication(
    config: &WebAuthnConfig,
    response: &Value,
    challenge: &str,
    credential: &PasskeyRecord,
) -> Option<AuthenticationVerification> {
    let id = response
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    if id != response.get("rawId").and_then(Value::as_str)? {
        return None;
    }
    if response.get("type").and_then(Value::as_str) != Some("public-key") {
        return None;
    }

    let assertion_response = response.get("response")?;
    let client_data = ClientData::decode(assertion_response.get("clientDataJSON")?.as_str()?)?;
    if !check_client_data(
        &client_data,
        "webauthn.get",
        challenge,
        config,
        &["present", "supported", "notSupported"],
    ) {
        return None;
    }
    if !check_top_origin(&client_data) {
        return None;
    }
    match assertion_response.get("userHandle") {
        None | Some(Value::Null) | Some(Value::String(_)) => {}
        Some(_) => return None,
    }

    let auth_data_bytes = decode_base64url(assertion_response.get("authenticatorData")?.as_str()?)?;
    let signature = decode_base64url(assertion_response.get("signature")?.as_str()?)?;

    let parsed = parse_auth_data(&auth_data_bytes, false)?;
    if !rp_id_hash_matches(&parsed.rp_id_hash, &config.rp_id) {
        return None;
    }
    if !parsed.user_present() || !parsed.user_verified() {
        return None;
    }
    let new_counter = i64::from(parsed.counter);
    if (new_counter > 0 || credential.counter > 0) && new_counter <= credential.counter {
        return None;
    }

    let (stored_key, _) = decode_cbor(&credential.public_key)?;
    let key = CoseKey::parse(&stored_key)?;
    let mut signed = auth_data_bytes;
    signed.extend_from_slice(&Sha256::digest(&client_data.raw));
    if !verify_signature(&key, &signature, &signed) {
        return None;
    }

    Some(AuthenticationVerification {
        verified: true,
        new_counter,
    })
}
