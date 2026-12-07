//! Postgres repository implementations, one module per application port.
//!
//! Each module implements its `curved-application` repository trait directly
//! on [`crate::db::PgStore`] and keeps SQL text, bind order, and ordering
//! clauses byte-identical to the TypeScript source.

pub mod agents;
pub mod auth_sessions;
pub mod features;
pub mod issue_events;
pub mod issue_meta;
pub mod issues;
pub mod labels;
pub mod passkey_challenges;
pub mod passkeys;
pub mod projects;
pub mod relations;
