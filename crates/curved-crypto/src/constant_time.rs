//! Timing-safe comparison of secrets.

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Compares two secrets without leaking their contents through timing.
///
/// Both sides are hashed first so the comparison length is fixed regardless of
/// the input lengths. Mirrors `constantTimeEqual` in
/// `src/adapters/timing-safe.ts`.
pub fn constant_time_equal(left: &str, right: &str) -> bool {
    let left_digest = Sha256::digest(left.as_bytes());
    let right_digest = Sha256::digest(right.as_bytes());
    left_digest.ct_eq(&right_digest).into()
}

#[cfg(test)]
mod tests {
    use super::constant_time_equal;

    #[test]
    fn equal_secrets_match() {
        assert!(constant_time_equal("crv_abc123", "crv_abc123"));
    }

    #[test]
    fn different_secrets_do_not_match() {
        assert!(!constant_time_equal("crv_abc123", "crv_abc124"));
    }

    #[test]
    fn comparison_is_length_independent() {
        // Hashes are fixed-size, so inputs of different lengths still compare.
        assert!(!constant_time_equal("short", "a much longer secret value"));
        assert!(constant_time_equal("", ""));
        assert!(!constant_time_equal("", "x"));
    }
}
