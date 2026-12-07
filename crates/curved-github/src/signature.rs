//! HMAC-SHA256 webhook signature helpers.
//!
//! These mirror the Node webhook header helper: the shared secret is read from
//! the environment by the caller and passed in as bytes, so it never appears on
//! argv and cannot leak through a process listing.

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Computes the lowercase hex HMAC-SHA256 of `message` under `secret`.
pub fn hmac_sha256_hex(secret: &[u8], message: &[u8]) -> String {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("HMAC accepts keys of any size");
    mac.update(message);
    hex::encode(mac.finalize().into_bytes())
}

/// Formats the value carried by the GitHub `X-Hub-Signature-256` header.
pub fn signature(secret: &[u8], message: &[u8]) -> String {
    format!("sha256={}", hmac_sha256_hex(secret, message))
}
