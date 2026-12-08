//! HTTP surface for Curved: the axum application, the 404 fallback, request
//! logging, and the graceful-shutdown serve loop.
//!
//! B0 answers every request 404 and exposes no API routes. Auth, webhooks, SSE,
//! and static assets are adopted from the workspace pin table as their slices
//! land.

pub mod app;

pub use app::{create_app, serve};
