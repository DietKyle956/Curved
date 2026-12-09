//! HTTP surface for Curved: the axum application, request authentication, the
//! Node error contract, request logging, and the graceful-shutdown serve loop.
//!
//! B1 moves the native read routes behind Caddy. Every unknown path and method
//! stays on the constant JSON 404; auth, webhooks, SSE, and static assets are
//! adopted from the workspace pin table as their slices land.

pub mod app;
pub mod auth;
pub mod body;
pub mod error;
pub mod routes;
pub mod sse;
pub mod webhook;

pub use app::{AppState, create_app, serve};
