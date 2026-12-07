//! GitHub adapter for Curved: webhook signature verification and payload
//! parsing.
//!
//! Adapter dependencies are adopted from the workspace pin table as their
//! slice lands.

pub mod signature;

pub use signature::{hmac_sha256_hex, signature};
