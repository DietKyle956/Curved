//! HTTP surface for Curved: the axum application, request authentication, the
//! Node error contract, request logging, and the graceful-shutdown serve loop.
//!
//! The native read routes run behind Caddy. Static assets are served natively
//! too: [`spa`] reproduces `spa.ts` for top-level `GET`/`HEAD`, from
//! `CURVED_WEB_DIST`, `<cwd>/web/dist` in debug builds, or the `web/dist`
//! embedded in release builds. Every unknown path and method, and every
//! non-static branch not yet adopted, stays on the constant JSON 404.

pub mod app;
pub mod auth;
pub mod body;
pub mod error;
pub mod routes;
pub mod spa;
pub mod sse;
pub mod webhook;

pub use app::{AppState, create_app, create_app_with_mcp, serve};
pub use spa::Spa;
