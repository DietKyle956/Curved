//! Application layer for Curved: object-safe ports, use cases, and the shared
//! read model.
//!
//! It depends on the domain only. Adapter dependencies are adopted from the
//! workspace pin table as their slice lands.

pub mod auth;
pub mod error;
pub mod ports;
pub mod read_model;
pub mod use_cases;

pub use error::{AppError, AppResult, PortError};
pub use read_model::{hydrate_issue, to_issue};
