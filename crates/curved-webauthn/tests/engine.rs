//! Synthetic ceremony tests for the stateless engine. Responses are built
//! with `ed25519-dalek` and `p256` keys plus `ciborium`, mirroring what a
//! browser would send.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use ciborium::value::Value as CborValue;
use curved_application::ports::{PasskeyRecord, WebAuthnConfig, WebAuthnEngine};
use curved_domain::PasskeyDeviceType;
use curved_webauthn::Engine;
use ed25519_dalek::{Signer as _, SigningKey};
use ml_dsa::KeyExport as _;
use p256::ecdsa::SigningKey as P256SigningKey;
use p256::elliptic_curve::rand_core::OsRng;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ORIGIN: &str = "http://localhost:4747";
const RP_ID: &str = "localhost";
const ED25519_SEED: [u8; 32] = [7u8; 32];

fn config() -> WebAuthnConfig {
    WebAuthnConfig {
        rp_id: RP_ID.to_owned(),
        origins: vec![ORIGIN.to_owned()],
    }
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn cbor_bytes(value: &CborValue) -> Vec<u8> {
    let mut encoded = Vec::new();
    ciborium::ser::into_writer(value, &mut encoded).unwrap();
    encoded
}

fn integer(value: i64) -> CborValue {
    CborValue::Integer(value.into())
}

fn text(value: &str) -> CborValue {
    CborValue::Text(value.to_owned())
}

fn cose_ed25519(public_key: &[u8]) -> CborValue {
    CborValue::Map(vec![
        (integer(1), integer(1)),
        (integer(3), integer(-8)),
        (integer(-1), integer(6)),
        (integer(-2), CborValue::Bytes(public_key.to_vec())),
    ])
}

fn cose_es256(public_key: &[u8]) -> CborValue {
    assert_eq!(public_key.len(), 65);
    CborValue::Map(vec![
        (integer(1), integer(2)),
        (integer(3), integer(-7)),
        (integer(-1), integer(1)),
        (integer(-2), CborValue::Bytes(public_key[1..33].to_vec())),
        (integer(-3), CborValue::Bytes(public_key[33..65].to_vec())),
    ])
}

fn cose_mldsa44(public_key: &[u8]) -> CborValue {
    CborValue::Map(vec![
        (integer(1), integer(7)),
        (integer(3), integer(-48)),
        (integer(-1), CborValue::Bytes(public_key.to_vec())),
    ])
}

fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": kind,
        "challenge": challenge,
        "origin": origin,
        "crossOrigin": false,
    }))
    .unwrap()
}

fn auth_data(
    rp_id: &str,
    flags: u8,
    counter: u32,
    credential: Option<(&[u8], &CborValue)>,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&Sha256::digest(rp_id.as_bytes()));
    bytes.push(flags);
    bytes.extend_from_slice(&counter.to_be_bytes());
    if let Some((credential_id, key)) = credential {
        bytes.extend_from_slice(&[0u8; 16]);
        bytes.extend_from_slice(&(credential_id.len() as u16).to_be_bytes());
        bytes.extend_from_slice(credential_id);
        bytes.extend_from_slice(&cbor_bytes(key));
    }
    bytes
}

fn attestation_object(format: &str, att_stmt: &CborValue, auth_data: &[u8]) -> Vec<u8> {
    cbor_bytes(&CborValue::Map(vec![
        (text("fmt"), text(format)),
        (text("attStmt"), att_stmt.clone()),
        (text("authData"), CborValue::Bytes(auth_data.to_vec())),
    ]))
}

fn registration_response(
    challenge: &str,
    origin: &str,
    rp_id: &str,
    credential_id: &[u8],
    key: &CborValue,
) -> Value {
    let client_data = client_data("webauthn.create", challenge, origin);
    let auth_data = auth_data(rp_id, 0x45, 0, Some((credential_id, key)));
    let attestation = attestation_object("none", &CborValue::Map(Vec::new()), &auth_data);
    json!({
        "id": b64(credential_id),
        "rawId": b64(credential_id),
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "clientDataJSON": b64(&client_data),
            "attestationObject": b64(&attestation),
            "transports": ["internal"],
        },
    })
}

fn packed_registration_response(
    challenge: &str,
    credential_id: &[u8],
    key: &CborValue,
    keypair: &SigningKey,
) -> Value {
    let client_data = client_data("webauthn.create", challenge, ORIGIN);
    let auth_data = auth_data(RP_ID, 0x45, 0, Some((credential_id, key)));
    let mut signed = auth_data.clone();
    signed.extend_from_slice(&Sha256::digest(&client_data));
    let signature = keypair.sign(&signed);
    let att_stmt = CborValue::Map(vec![
        (text("alg"), integer(-8)),
        (text("sig"), CborValue::Bytes(signature.to_bytes().to_vec())),
    ]);
    let attestation = attestation_object("packed", &att_stmt, &auth_data);
    json!({
        "id": b64(credential_id),
        "rawId": b64(credential_id),
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "clientDataJSON": b64(&client_data),
            "attestationObject": b64(&attestation),
        },
    })
}

fn assertion_json(
    credential_id: &[u8],
    client_data: &[u8],
    auth_data: &[u8],
    signature: &[u8],
) -> Value {
    json!({
        "id": b64(credential_id),
        "rawId": b64(credential_id),
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "clientDataJSON": b64(client_data),
            "authenticatorData": b64(auth_data),
            "signature": b64(signature),
            "userHandle": null,
        },
    })
}

fn record(id: &str, public_key: Vec<u8>, counter: i64) -> PasskeyRecord {
    PasskeyRecord {
        id: id.to_owned(),
        nickname: "Test".to_owned(),
        device_type: PasskeyDeviceType::SingleDevice,
        backed_up: false,
        rp_id: Some(RP_ID.to_owned()),
        public_key,
        counter,
        transports: vec!["internal".to_owned()],
        created_at: Utc::now(),
        last_used_at: None,
    }
}

fn set_query_string(response: &mut Value, key: &str, value: &str) {
    // Finds the clientDataJSON object and rewrites one of its fields.
    let raw = response["response"]["clientDataJSON"].as_str().unwrap();
    let bytes = URL_SAFE_NO_PAD.decode(raw).unwrap();
    let mut client: Value = serde_json::from_slice(&bytes).unwrap();
    client[key] = Value::String(value.to_owned());
    response["response"]["clientDataJSON"] =
        Value::String(b64(&serde_json::to_vec(&client).unwrap()));
}

#[tokio::test]
async fn registration_options_match_the_golden_shape() {
    let cfg = config();
    let other_credential = record("cred-other", Vec::new(), 0);
    let mut foreign = record("cred-foreign", Vec::new(), 0);
    foreign.rp_id = Some("example.test".to_owned());
    let generated = Engine
        .registration_options(&cfg, &[other_credential, foreign])
        .await
        .unwrap();

    assert_eq!(generated.challenge.len(), 43);
    assert_eq!(
        generated.options,
        json!({
            "challenge": generated.challenge,
            "rp": { "name": "Curved", "id": "localhost" },
            "user": {
                "id": "Y3VydmVkLWh1bWFu",
                "name": "curved",
                "displayName": "Curved human",
            },
            "pubKeyCredParams": [
                { "alg": -48, "type": "public-key" },
                { "alg": -8, "type": "public-key" },
                { "alg": -7, "type": "public-key" },
                { "alg": -257, "type": "public-key" },
            ],
            "timeout": 60000,
            "attestation": "none",
            "excludeCredentials": [
                { "id": "cred-other", "transports": ["internal"], "type": "public-key" },
            ],
            "authenticatorSelection": {
                "residentKey": "required",
                "userVerification": "required",
                "requireResidentKey": true,
            },
            "extensions": { "credProps": true },
            "hints": [],
        })
    );
}

#[tokio::test]
async fn authentication_options_match_the_golden_shape() {
    let cfg = config();
    let credential = record("cred-1", Vec::new(), 0);
    let generated = Engine
        .authentication_options(&cfg, &[credential])
        .await
        .unwrap();
    assert_eq!(
        generated.options,
        json!({
            "rpId": "localhost",
            "challenge": generated.challenge,
            "allowCredentials": [
                { "id": "cred-1", "transports": ["internal"], "type": "public-key" },
            ],
            "timeout": 60000,
            "userVerification": "required",
            "hints": ["client-device"],
        })
    );
}

#[tokio::test]
async fn ed25519_registration_then_authentication() {
    let cfg = config();
    let keypair = SigningKey::from_bytes(&ED25519_SEED);
    let key = cose_ed25519(&keypair.verifying_key().to_bytes());
    let credential_id = b"cred-1";

    let generated = Engine.registration_options(&cfg, &[]).await.unwrap();
    let response = registration_response(&generated.challenge, ORIGIN, RP_ID, credential_id, &key);
    let verified = Engine
        .verify_registration(&cfg, &response, &generated.challenge)
        .await
        .unwrap();
    assert!(verified.verified);
    assert_eq!(verified.credential_id, b64(credential_id));
    assert_eq!(verified.counter, 0);
    assert_eq!(verified.transports, vec!["internal"]);
    assert_eq!(verified.device_type, PasskeyDeviceType::SingleDevice);
    assert!(!verified.backed_up);
    assert!(!verified.public_key.is_empty());

    let credential = record(&verified.credential_id, verified.public_key.clone(), 0);
    let client = client_data("webauthn.get", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x05, 1, None);
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature = keypair.sign(&signed);
    let assertion = assertion_json(credential_id, &client, &auth, &signature.to_bytes());

    let result = Engine
        .verify_authentication(&cfg, &assertion, &generated.challenge, &credential)
        .await
        .unwrap();
    assert!(result.verified);
    assert_eq!(result.new_counter, 1);
}

#[tokio::test]
async fn packed_self_attestation_verifies() {
    let cfg = config();
    let keypair = SigningKey::from_bytes(&ED25519_SEED);
    let key = cose_ed25519(&keypair.verifying_key().to_bytes());
    let credential_id = b"cred-packed";

    let generated = Engine.registration_options(&cfg, &[]).await.unwrap();
    let response =
        packed_registration_response(&generated.challenge, credential_id, &key, &keypair);
    let verified = Engine
        .verify_registration(&cfg, &response, &generated.challenge)
        .await
        .unwrap();
    assert!(verified.verified);
    assert_eq!(verified.credential_id, b64(credential_id));
}

#[tokio::test]
async fn es256_registration_then_authentication() {
    let cfg = config();
    let keypair = P256SigningKey::random(&mut OsRng);
    let public_key = keypair.verifying_key().to_encoded_point(false);
    let key = cose_es256(public_key.as_bytes());
    let credential_id = b"cred-es";

    let generated = Engine.registration_options(&cfg, &[]).await.unwrap();
    let response = registration_response(&generated.challenge, ORIGIN, RP_ID, credential_id, &key);
    let verified = Engine
        .verify_registration(&cfg, &response, &generated.challenge)
        .await
        .unwrap();
    assert!(verified.verified);

    let credential = record(&verified.credential_id, verified.public_key.clone(), 0);
    let client = client_data("webauthn.get", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x05, 1, None);
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature: p256::ecdsa::Signature = keypair.sign(&signed);
    let assertion = assertion_json(credential_id, &client, &auth, signature.to_der().as_bytes());

    let result = Engine
        .verify_authentication(&cfg, &assertion, &generated.challenge, &credential)
        .await
        .unwrap();
    assert!(result.verified);
    assert_eq!(result.new_counter, 1);
}

#[tokio::test]
async fn mldsa44_registration_then_authentication() {
    use ml_dsa::{Generate as _, Keypair as _, MlDsa44, SignatureEncoding as _, Signer as _};

    let cfg = config();
    let keypair = ml_dsa::SigningKey::<MlDsa44>::generate();
    let public_key = keypair.verifying_key().to_bytes();
    assert_eq!(public_key.len(), 1312);
    let key = cose_mldsa44(&public_key);
    let credential_id = b"cred-mldsa";

    let generated = Engine.registration_options(&cfg, &[]).await.unwrap();
    let response = registration_response(&generated.challenge, ORIGIN, RP_ID, credential_id, &key);
    let verified = Engine
        .verify_registration(&cfg, &response, &generated.challenge)
        .await
        .unwrap();
    assert!(verified.verified, "ML-DSA-44 registration must verify");

    let credential = record(&verified.credential_id, verified.public_key.clone(), 0);
    let client = client_data("webauthn.get", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x05, 1, None);
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature = keypair.sign(&signed);
    let signature_bytes = signature.to_bytes();
    assert_eq!(signature_bytes.len(), 2420);
    let assertion = assertion_json(credential_id, &client, &auth, signature_bytes.as_slice());

    let result = Engine
        .verify_authentication(&cfg, &assertion, &generated.challenge, &credential)
        .await
        .unwrap();
    assert!(result.verified);
    assert_eq!(result.new_counter, 1);

    let mut tampered = signature_bytes.as_slice().to_vec();
    tampered[0] ^= 0xff;
    let tampered_assertion = assertion_json(credential_id, &client, &auth, &tampered);
    let rejected = Engine
        .verify_authentication(&cfg, &tampered_assertion, &generated.challenge, &credential)
        .await
        .unwrap();
    assert!(!rejected.verified);
}

#[tokio::test]
async fn registration_rejects_bad_challenge_origin_and_rp_id() {
    let cfg = config();
    let keypair = SigningKey::from_bytes(&ED25519_SEED);
    let key = cose_ed25519(&keypair.verifying_key().to_bytes());
    let generated = Engine.registration_options(&cfg, &[]).await.unwrap();

    let mut wrong_challenge =
        registration_response(&generated.challenge, ORIGIN, RP_ID, b"id", &key);
    set_query_string(&mut wrong_challenge, "challenge", "AAAA");
    assert!(
        !Engine
            .verify_registration(&cfg, &wrong_challenge, &generated.challenge)
            .await
            .unwrap()
            .verified
    );

    let wrong_origin =
        registration_response(&generated.challenge, "http://evil.test", RP_ID, b"id", &key);
    assert!(
        !Engine
            .verify_registration(&cfg, &wrong_origin, &generated.challenge)
            .await
            .unwrap()
            .verified
    );

    let wrong_rp = registration_response(&generated.challenge, ORIGIN, "evil.test", b"id", &key);
    assert!(
        !Engine
            .verify_registration(&cfg, &wrong_rp, &generated.challenge)
            .await
            .unwrap()
            .verified
    );

    let malformed = json!({ "id": "x", "rawId": "x", "type": "public-key", "response": {} });
    assert!(
        !Engine
            .verify_registration(&cfg, &malformed, &generated.challenge)
            .await
            .unwrap()
            .verified
    );
}

#[tokio::test]
async fn registration_rejects_missing_user_verification_and_backup_state() {
    let cfg = config();
    let keypair = SigningKey::from_bytes(&ED25519_SEED);
    let key = cose_ed25519(&keypair.verifying_key().to_bytes());
    let generated = Engine.registration_options(&cfg, &[]).await.unwrap();

    // UP|AT only, no UV.
    let client = client_data("webauthn.create", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x41, 0, Some((b"id", &key)));
    let attestation = attestation_object("none", &CborValue::Map(Vec::new()), &auth);
    let no_uv = json!({
        "id": b64(b"id"),
        "rawId": b64(b"id"),
        "type": "public-key",
        "response": {
            "clientDataJSON": b64(&client),
            "attestationObject": b64(&attestation),
        },
    });
    assert!(
        !Engine
            .verify_registration(&cfg, &no_uv, &generated.challenge)
            .await
            .unwrap()
            .verified
    );

    // BS set without BE is an impossible state.
    let client = client_data("webauthn.create", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x55, 0, Some((b"id", &key)));
    let attestation = attestation_object("none", &CborValue::Map(Vec::new()), &auth);
    let bad_backup = json!({
        "id": b64(b"id"),
        "rawId": b64(b"id"),
        "type": "public-key",
        "response": {
            "clientDataJSON": b64(&client),
            "attestationObject": b64(&attestation),
        },
    });
    assert!(
        !Engine
            .verify_registration(&cfg, &bad_backup, &generated.challenge)
            .await
            .unwrap()
            .verified
    );
}

#[tokio::test]
async fn authentication_rejects_tampered_inputs() {
    let cfg = config();
    let keypair = SigningKey::from_bytes(&ED25519_SEED);
    let key = cose_ed25519(&keypair.verifying_key().to_bytes());
    let credential_id = b"cred-1";
    let generated = Engine.registration_options(&cfg, &[]).await.unwrap();
    let registered = Engine
        .verify_registration(
            &cfg,
            &registration_response(&generated.challenge, ORIGIN, RP_ID, credential_id, &key),
            &generated.challenge,
        )
        .await
        .unwrap();
    let credential = record(&registered.credential_id, registered.public_key, 0);

    let client = client_data("webauthn.get", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x05, 1, None);
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature = keypair.sign(&signed);

    // Good response verifies.
    let good = assertion_json(credential_id, &client, &auth, &signature.to_bytes());
    assert!(
        Engine
            .verify_authentication(&cfg, &good, &generated.challenge, &credential)
            .await
            .unwrap()
            .verified
    );

    // Bad signature.
    let mut bad_signature = signature.to_bytes().to_vec();
    bad_signature[0] ^= 0xff;
    let tampered = assertion_json(credential_id, &client, &auth, &bad_signature);
    assert!(
        !Engine
            .verify_authentication(&cfg, &tampered, &generated.challenge, &credential)
            .await
            .unwrap()
            .verified
    );

    // Bad challenge.
    let mut response = good.clone();
    set_query_string(&mut response, "challenge", "AAAA");
    assert!(
        !Engine
            .verify_authentication(&cfg, &response, &generated.challenge, &credential)
            .await
            .unwrap()
            .verified
    );

    // Bad origin.
    let mut response = good.clone();
    set_query_string(&mut response, "origin", "http://evil.test");
    assert!(
        !Engine
            .verify_authentication(&cfg, &response, &generated.challenge, &credential)
            .await
            .unwrap()
            .verified
    );

    // Wrong RP ID hash.
    let client = client_data("webauthn.get", &generated.challenge, ORIGIN);
    let wrong_rp = auth_data("evil.test", 0x05, 1, None);
    let mut signed = wrong_rp.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature = keypair.sign(&signed);
    let response = assertion_json(credential_id, &client, &wrong_rp, &signature.to_bytes());
    assert!(
        !Engine
            .verify_authentication(&cfg, &response, &generated.challenge, &credential)
            .await
            .unwrap()
            .verified
    );

    // Counter did not advance past the stored value.
    let client = client_data("webauthn.get", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x05, 1, None);
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature = keypair.sign(&signed);
    let response = assertion_json(credential_id, &client, &auth, &signature.to_bytes());
    let advanced = record(&credential.id, credential.public_key.clone(), 1);
    assert!(
        !Engine
            .verify_authentication(&cfg, &response, &generated.challenge, &advanced)
            .await
            .unwrap()
            .verified
    );

    // UV missing.
    let client = client_data("webauthn.get", &generated.challenge, ORIGIN);
    let auth = auth_data(RP_ID, 0x01, 2, None);
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature = keypair.sign(&signed);
    let response = assertion_json(credential_id, &client, &auth, &signature.to_bytes());
    assert!(
        !Engine
            .verify_authentication(&cfg, &response, &generated.challenge, &credential)
            .await
            .unwrap()
            .verified
    );
}
