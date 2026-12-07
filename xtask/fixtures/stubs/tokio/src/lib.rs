//! Stand-in for the tokio runtime used by the architecture fixtures.
//!
//! This package lives outside every fixture workspace and declares its own
//! workspace root, so `cargo metadata --no-deps` reports it as a non-member
//! external dependency.

pub fn marker() {}
