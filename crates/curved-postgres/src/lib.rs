//! Postgres adapters for Curved: pool and transaction stores, repositories,
//! the custom migration runner, and the LISTEN event hub.
//!
//! Every repository implements an application port trait directly on
//! [`db::PgStore`], so the same methods run against the pool and inside a
//! transaction. Adapter dependencies are adopted from the workspace pin table
//! as their slice lands.

pub mod bind;
pub mod db;
pub mod event_hub;
pub mod migrate;
pub mod repositories;
