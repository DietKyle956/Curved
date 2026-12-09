//! Binary-level contract for the native passkey routes.
//!
//! Like `http_reads.rs` and `http_sessions.rs`, every case drives the real
//! `curved serve` child over a raw loopback socket against a freshly migrated
//! throwaway database. The route cases pin the Node contract recorded in
//! `test/parity/golden/http-edge.json`; the ceremony case completes a real
//! registration and assertion with a synthetic Ed25519 credential, so the
//! stateless `curved_webauthn::Engine` is exercised end to end.

mod http_support;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ciborium::value::Value as Cbor;
use curved_testing::TestDb;
use ed25519_dalek::{Signer as _, SigningKey};
use http_support::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The origin the shared harness configures for the serve child.
const ORIGIN: &str = "http://localhost:4747";
/// The RP ID the shared harness configures for the serve child.
const RP_ID: &str = "localhost";
/// A fixed 32-byte credential id: long enough for WebAuthn L2 and stable so
/// the expected JSON is deterministic.
const CREDENTIAL_ID: [u8; 32] = [7; 32];

/// Seeds one usable `localhost` credential for the passkey read routes.
async fn seeded_db(label: &str) -> (TestDb, String) {
    let db = fresh_db(label).await;
    let agent_token = db.seed_agent("alice").await.expect("seed agent alice");
    let sql = format!(
        "{SEED_SQL}\ninsert into auth_sessions (token_hash, method, expires_at)\n\
         values (encode(sha256(convert_to('{SESSION_COOKIE}', 'UTF8')), 'hex'),\n\
         'token', now() + interval '1 day');"
    );
    db.execute(&sql).await.expect("seed the passkey fixture");
    (db, agent_token)
}

const SEED_SQL: &str = r#"
insert into passkey_credentials
  (id, public_key, counter, transports, device_type, backed_up, nickname, rp_id)
values
  ('cred-1', '\x00'::bytea, 0, array['internal'], 'singleDevice', false, 'Phone', 'localhost');
"#;

const SESSION_COOKIE: &str = "abcdefghijklmnopqrstuvwxyzABCDEF";

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn json_body(value: &Value) -> String {
    serde_json::to_string(value).expect("serialize a request body")
}

fn human(server: &Server, method: &str, path: &str) -> HttpResponse {
    let authorization = bearer(UI_TOKEN);
    server.call(method, path, Some(&authorization), None)
}

/// Splits the single `set-cookie` header into its name/value pair.
fn cookie_name_value(response: &HttpResponse) -> (String, String) {
    let set_cookie = response
        .header("set-cookie")
        .expect("a login response sets the session cookie");
    let (pair, _) = set_cookie.split_once(';').expect("cookie attributes");
    let (name, value) = pair.split_once('=').expect("cookie name/value");
    (name.to_owned(), value.to_owned())
}

fn assert_nonce(value: &str) {
    assert_eq!(value.len(), 32, "the cookie carries a 32-character nonce");
    assert!(
        value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "the nonce is base64url: {value}"
    );
}

/// Encodes one CBOR value to bytes.
fn cbor_bytes(value: &Cbor) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::ser::into_writer(value, &mut out).expect("encode CBOR");
    out
}

/// The COSE key for an Ed25519 public key (`kty` OKP, alg EdDSA).
fn cose_ed25519(public_key: &[u8]) -> Vec<u8> {
    let key = Cbor::Map(vec![
        (Cbor::Integer(1i64.into()), Cbor::Integer(1i64.into())),
        (Cbor::Integer(3i64.into()), Cbor::Integer((-8i64).into())),
        (Cbor::Integer((-1i64).into()), Cbor::Integer(6i64.into())),
        (
            Cbor::Integer((-2i64).into()),
            Cbor::Bytes(public_key.to_vec()),
        ),
    ]);
    cbor_bytes(&key)
}

fn client_data(kind: &str, challenge: &str) -> Vec<u8> {
    format!(
        "{{\"type\":\"{kind}\",\"challenge\":\"{challenge}\",\"origin\":\"{ORIGIN}\",\"crossOrigin\":false}}"
    )
    .into_bytes()
}

/// A `none` attestation of the Ed25519 key with the fixed credential id.
fn attestation_object(keypair: &SigningKey) -> Vec<u8> {
    let mut auth_data = Vec::new();
    auth_data.extend_from_slice(&Sha256::digest(RP_ID.as_bytes()));
    // UP | UV | AT.
    auth_data.push(0x45);
    auth_data.extend_from_slice(&0u32.to_be_bytes());
    auth_data.extend_from_slice(&[0u8; 16]);
    auth_data.extend_from_slice(&(CREDENTIAL_ID.len() as u16).to_be_bytes());
    auth_data.extend_from_slice(&CREDENTIAL_ID);
    auth_data.extend_from_slice(&cose_ed25519(&keypair.verifying_key().to_bytes()));

    cbor_bytes(&Cbor::Map(vec![
        (Cbor::Text("fmt".to_owned()), Cbor::Text("none".to_owned())),
        (Cbor::Text("attStmt".to_owned()), Cbor::Map(Vec::new())),
        (Cbor::Text("authData".to_owned()), Cbor::Bytes(auth_data)),
    ]))
}

fn registration_response(client_data: &[u8], attestation: &[u8]) -> Value {
    json!({
        "id": b64(&CREDENTIAL_ID),
        "rawId": b64(&CREDENTIAL_ID),
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "clientDataJSON": b64(client_data),
            "attestationObject": b64(attestation),
            "transports": ["internal"],
        },
    })
}

/// An assertion over the given challenge with counter 1.
fn assertion_response(keypair: &SigningKey, challenge: &str) -> Value {
    let client = client_data("webauthn.get", challenge);
    let mut auth_data = Vec::new();
    auth_data.extend_from_slice(&Sha256::digest(RP_ID.as_bytes()));
    // UP | UV.
    auth_data.push(0x05);
    auth_data.extend_from_slice(&1u32.to_be_bytes());

    let mut signed = auth_data.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature = keypair.sign(&signed);

    json!({
        "id": b64(&CREDENTIAL_ID),
        "rawId": b64(&CREDENTIAL_ID),
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "clientDataJSON": b64(&client),
            "authenticatorData": b64(&auth_data),
            "signature": b64(&signature.to_bytes()),
            "userHandle": null,
        },
    })
}

fn registration_options(challenge_id: &str, challenge: &str, exclude: Value) -> Value {
    json!({
        "challengeId": challenge_id,
        "options": {
            "challenge": challenge,
            "rp": {"name": "Curved", "id": RP_ID},
            "user": {
                "id": "Y3VydmVkLWh1bWFu",
                "name": "curved",
                "displayName": "Curved human",
            },
            "pubKeyCredParams": [
                {"alg": -48, "type": "public-key"},
                {"alg": -8, "type": "public-key"},
                {"alg": -7, "type": "public-key"},
                {"alg": -257, "type": "public-key"},
            ],
            "timeout": 60000,
            "attestation": "none",
            "excludeCredentials": exclude,
            "authenticatorSelection": {
                "residentKey": "required",
                "userVerification": "required",
                "requireResidentKey": true,
            },
            "extensions": {"credProps": true},
            "hints": [],
        },
    })
}

fn login_options(challenge_id: &str, challenge: &str, allow: Value) -> Value {
    json!({
        "challengeId": challenge_id,
        "options": {
            "rpId": RP_ID,
            "challenge": challenge,
            "allowCredentials": allow,
            "timeout": 60000,
            "userVerification": "required",
            "hints": ["client-device"],
        },
    })
}

fn seeded_credential() -> Value {
    json!({
        "id": "cred-1",
        "transports": ["internal"],
        "type": "public-key",
    })
}

#[tokio::test]
async fn passkey_routes_match_the_node_contract() {
    let (db, agent_token) = seeded_db("http_passkeys_routes").await;
    let server = Server::start(&db);
    let agent = bearer(&agent_token);

    // Availability stays public, uncached, and reports the seeded credential.
    let response = server.call("GET", "/api/passkeys/available", None, None);
    assert_eq!(
        response.header("cache-control"),
        Some("no-store"),
        "availability is never cached"
    );
    assert_json(
        &response,
        200,
        &json!({"available": true, "otherDomain": 0}),
    );

    // Listing requires a human: no credentials is 401, an agent is 403.
    assert_json(
        &server.call("GET", "/api/passkeys", None, None),
        401,
        &not_authenticated("authentication required"),
    );
    assert_json(
        &server.call("GET", "/api/passkeys", Some(&agent), None),
        403,
        &forbidden("this action is restricted to humans"),
    );
    assert_json(
        &human(&server, "GET", "/api/passkeys"),
        200,
        &json!({
            "passkeys": [{
                "id": "cred-1",
                "nickname": "Phone",
                "deviceType": "singleDevice",
                "backedUp": false,
                "rpId": "localhost",
                "usable": true,
                "createdAt": "<timestamp>",
                "lastUsedAt": null,
            }]
        }),
    );

    // Registration options are available to a human and exclude the seeded
    // localhost credential, field for field.
    let response = human(&server, "POST", "/api/passkeys/options");
    assert_eq!(response.status, 200);
    let body: Value = serde_json::from_str(&response.body).expect("options JSON");
    let challenge = body["options"]["challenge"]
        .as_str()
        .expect("an options challenge")
        .to_owned();
    assert!(
        challenge
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "the challenge is base64url: {challenge}"
    );
    let challenge_id = body["challengeId"]
        .as_str()
        .expect("a challenge id")
        .to_owned();
    assert_nonce(&challenge_id);
    assert_json(
        &response,
        200,
        &registration_options(&challenge_id, &challenge, json!([seeded_credential()])),
    );

    // An agent cannot start a registration ceremony.
    assert_json(
        &server.call("POST", "/api/passkeys/options", Some(&agent), None),
        403,
        &forbidden("this action is restricted to humans"),
    );

    // Login options are public and allow the seeded credential.
    let response = server.call("POST", "/api/session/passkey/options", None, None);
    assert_eq!(response.status, 200);
    let body: Value = serde_json::from_str(&response.body).expect("login options JSON");
    let challenge = body["options"]["challenge"]
        .as_str()
        .expect("a login challenge")
        .to_owned();
    let challenge_id = body["challengeId"]
        .as_str()
        .expect("a login challenge id")
        .to_owned();
    assert_nonce(&challenge_id);
    assert_json(
        &response,
        200,
        &login_options(&challenge_id, &challenge, json!([seeded_credential()])),
    );

    // Login options ignore trailing segments, but a wrong method does not.
    let response = server.call("POST", "/api/session/passkey/options/ignored", None, None);
    assert_eq!(response.status, 200, "options ignores trailing segments");
    assert_json(
        &server.call("GET", "/api/session/passkey/options", None, None),
        404,
        &route_not_found(),
    );

    // Registration body checks run auth first, then the challenge lookup.
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/passkeys",
            &json_body(&json!({
                "challengeId": "missing",
                "response": {},
            })),
        ),
        400,
        &validation("passkey registration challenge is missing or expired"),
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/passkeys",
            &json_body(&json!({"challengeId": "missing"})),
        ),
        400,
        &validation("\"response\" must be an object"),
    );
    assert_json(
        &human_call(
            &server,
            "POST",
            "/api/passkeys",
            &json_body(&json!({"challengeId": 5, "response": {}})),
        ),
        400,
        &validation("\"challengeId\" must be a string"),
    );

    // Deletion: an unknown id is a service 404; a malformed escape is the
    // internal 500 the Node URIError produces; extra segments stay 404.
    assert_json(
        &human(&server, "DELETE", "/api/passkeys/cred-missing"),
        404,
        &not_found("passkey not found"),
    );
    let response = human(&server, "DELETE", "/api/passkeys/%ZZ");
    assert_json(
        &response,
        500,
        &json!({"error": {"code": "internal", "message": "Internal server error"}}),
    );
    assert_json(
        &human(&server, "DELETE", "/api/passkeys/cred-1/extra"),
        404,
        &route_not_found(),
    );

    // Wrong methods and extra segments are the constant route 404.
    for (method, path) in [
        ("POST", "/api/passkeys/available"),
        ("GET", "/api/passkeys/options"),
        ("GET", "/api/passkeys/available/extra"),
        ("POST", "/api/passkeys/options/extra"),
        ("PATCH", "/api/passkeys"),
        ("DELETE", "/api/passkeys"),
        ("GET", "/api/session/passkey"),
        ("POST", "/api/session/passkey/extra"),
        ("DELETE", "/api/session/passkey"),
    ] {
        assert_json(&human(&server, method, path), 404, &route_not_found());
    }

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn registration_and_login_complete_a_synthetic_ceremony() {
    let db = fresh_db("http_passkeys_ceremony").await;
    let server = Server::start(&db);

    // Nothing is registered yet, so the public probe is false.
    assert_json(
        &server.call("GET", "/api/passkeys/available", None, None),
        200,
        &json!({"available": false, "otherDomain": 0}),
    );

    // --- Registration -----------------------------------------------------
    let response = human(&server, "POST", "/api/passkeys/options");
    assert_eq!(response.status, 200);
    let body: Value = serde_json::from_str(&response.body).expect("registration options");
    let challenge_id = body["challengeId"]
        .as_str()
        .expect("a registration challenge id")
        .to_owned();
    let challenge = body["options"]["challenge"]
        .as_str()
        .expect("a registration challenge")
        .to_owned();

    let keypair = SigningKey::from_bytes(&[7u8; 32]);
    let client = client_data("webauthn.create", &challenge);
    let attestation = attestation_object(&keypair);
    let response_body = json!({
        "challengeId": challenge_id,
        "response": registration_response(&client, &attestation),
    });
    let registered = human_call(&server, "POST", "/api/passkeys", &json_body(&response_body));
    assert_eq!(
        registered.status, 201,
        "registration failed: {}",
        registered.body
    );
    let registered: Value = serde_json::from_str(&registered.body).expect("passkey JSON");
    assert_eq!(registered["passkey"]["id"], b64(&CREDENTIAL_ID));
    assert_eq!(registered["passkey"]["nickname"], "Passkey");
    assert_eq!(registered["passkey"]["deviceType"], "singleDevice");
    assert_eq!(registered["passkey"]["backedUp"], false);
    assert_eq!(registered["passkey"]["rpId"], RP_ID);
    assert_eq!(registered["passkey"]["usable"], true);
    assert_eq!(registered["passkey"]["lastUsedAt"], Value::Null);

    assert_json(
        &server.call("GET", "/api/passkeys/available", None, None),
        200,
        &json!({"available": true, "otherDomain": 0}),
    );

    // --- Login ------------------------------------------------------------
    let response = server.call("POST", "/api/session/passkey/options", None, None);
    assert_eq!(response.status, 200);
    let body: Value = serde_json::from_str(&response.body).expect("login options");
    let challenge_id = body["challengeId"]
        .as_str()
        .expect("a login challenge id")
        .to_owned();
    let challenge = body["options"]["challenge"]
        .as_str()
        .expect("a login challenge")
        .to_owned();

    let response_body = json!({
        "challengeId": challenge_id.clone(),
        "response": assertion_response(&keypair, &challenge),
    });
    let login = server.request(
        "POST",
        "/api/session/passkey",
        &[("Content-Type", "application/json")],
        Some(json_body(&response_body).as_bytes()),
    );
    assert_eq!(login.status, 200, "login failed: {}", login.body);
    assert_eq!(
        login.body, r#"{"actor":{"type":"human","name":null}}"#,
        "the passkey login returns the frozen actor envelope"
    );
    let (name, value) = cookie_name_value(&login);
    assert_eq!(name, "curved_session");
    assert_nonce(&value);
    assert!(
        login
            .header("set-cookie")
            .expect("set-cookie")
            .starts_with("curved_session="),
        "the login sets the session cookie"
    );

    // The minted cookie authenticates the human lane.
    assert_json(
        &server.call(
            "GET",
            "/api/me",
            None,
            Some(&format!("curved_session={value}")),
        ),
        200,
        &json!({"actor": {"type": "human", "name": null}}),
    );

    // The challenge was consumed, so replaying the same assertion is 401.
    assert_json(
        &server.request(
            "POST",
            "/api/session/passkey",
            &[("Content-Type", "application/json")],
            Some(json_body(&response_body).as_bytes()),
        ),
        401,
        &not_authenticated("passkey sign-in challenge is missing or expired"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}

#[tokio::test]
async fn login_options_require_a_localhost_credential() {
    let db = fresh_db("http_passkeys_no_credential").await;
    db.execute(
        "insert into passkey_credentials
           (id, public_key, counter, transports, device_type, backed_up, nickname, rp_id)
         values ('legacy', '\\x00'::bytea, 0, array['internal'], 'singleDevice', false, 'Old', 'old.example');",
    )
    .await
    .expect("seed an other-domain credential");
    let server = Server::start(&db);

    assert_json(
        &server.call("POST", "/api/session/passkey/options", None, None),
        400,
        &validation("no passkey is registered for this domain"),
    );

    drop(server);
    db.drop().await.expect("drop test database");
}
