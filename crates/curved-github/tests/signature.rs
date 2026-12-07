use curved_github::signature::{hmac_sha256_hex, signature};

const KNOWN_HEX: &str = "88aab3ede8d3adf94d26ab90d3bafd4a2083070c3bcce9c014ee04a443847c0b";

#[test]
fn known_webhook_vector() {
    assert_eq!(hmac_sha256_hex(b"secret", b"hello"), KNOWN_HEX);
    assert_eq!(
        signature(b"secret", b"hello"),
        format!("sha256={KNOWN_HEX}")
    );
}

#[test]
fn hex_output_is_lowercase() {
    let hex = hmac_sha256_hex(b"secret", b"hello");
    assert_eq!(hex.len(), 64);
    assert!(
        hex.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
}

#[test]
fn empty_message_is_a_well_formed_hmac() {
    let actual = signature(b"secret", b"");
    let hex = actual
        .strip_prefix("sha256=")
        .expect("signature carries the sha256= prefix");
    assert_eq!(hex.len(), 64);
    assert!(
        hex.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );

    // An HMAC of empty input is not the bare SHA-256 of empty input.
    assert_ne!(
        hex,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}
