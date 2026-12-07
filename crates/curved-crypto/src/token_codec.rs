//! Token minting and hashing.
//!
//! Mirrors `src/adapters/token-codec.ts`.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use curved_application::ports::TokenCodec;
use sha2::{Digest, Sha256};

const TOKEN_PREFIX: &str = "crv_";
const TOKEN_BYTES: usize = 24;
// 24 random bytes encode to exactly 32 base64url characters, the session
// cookie and challenge-id shape the HTTP contract asserts.
const NONCE_BYTES: usize = 24;

/// Mints plaintext tokens and derives the only form ever stored.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sha256TokenCodec;

impl Sha256TokenCodec {
    pub fn new() -> Self {
        Self
    }
}

impl TokenCodec for Sha256TokenCodec {
    fn mint(&self) -> String {
        let bytes = random_bytes::<TOKEN_BYTES>();
        format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    fn hash(&self, token: &str) -> String {
        hex::encode(Sha256::digest(token.as_bytes()))
    }

    fn mint_nonce(&self) -> String {
        URL_SAFE_NO_PAD.encode(random_bytes::<NONCE_BYTES>())
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("operating system random number generator unavailable");
    bytes
}

#[cfg(test)]
mod tests {
    use super::{Sha256TokenCodec, TOKEN_BYTES, TOKEN_PREFIX};
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use curved_application::ports::TokenCodec;

    fn is_base64url_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
    }

    #[test]
    fn mint_has_prefix_and_expected_length() {
        let token = Sha256TokenCodec::new().mint();
        assert!(token.starts_with(TOKEN_PREFIX), "token: {token}");
        assert_eq!(token.len(), TOKEN_PREFIX.len() + 32, "token: {token}");
    }

    #[test]
    fn mint_uses_base64url_alphabet() {
        let codec = Sha256TokenCodec::new();
        for _ in 0..32 {
            let token = codec.mint();
            let body = token.strip_prefix(TOKEN_PREFIX).expect("prefix");
            assert!(
                body.bytes().all(is_base64url_byte),
                "unexpected token body: {body}"
            );
            // 32 unpadded characters decode back to the 24 random bytes.
            let decoded = URL_SAFE_NO_PAD.decode(body).expect("valid base64url");
            assert_eq!(decoded.len(), TOKEN_BYTES);
        }
    }

    #[test]
    fn mint_is_random() {
        let codec = Sha256TokenCodec::new();
        assert_ne!(codec.mint(), codec.mint());
    }

    #[test]
    fn hash_matches_known_sha256_vector() {
        let digest = Sha256TokenCodec::new().hash("abc");
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hash_is_lowercase_hex_and_stable() {
        let codec = Sha256TokenCodec::new();
        let digest = codec.hash("crv_example-token");
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_eq!(digest, codec.hash("crv_example-token"));
    }

    #[test]
    fn mint_nonce_is_32_base64url_characters() {
        let codec = Sha256TokenCodec::new();
        for _ in 0..32 {
            let nonce = codec.mint_nonce();
            assert_eq!(nonce.len(), 32, "nonce: {nonce}");
            assert!(nonce.bytes().all(is_base64url_byte), "nonce: {nonce}");
        }
    }
}
