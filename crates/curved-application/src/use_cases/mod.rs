//! Use cases, one module per `src/application/*.ts` file. Each module is a
//! behaviour-for-behaviour port of its TypeScript counterpart.

use curved_domain::{ErrorCode, ServiceError};

use crate::error::{AppError, PortError};

/// Translates the one foreign error permitted across a port into the use-case
/// surface. `Duplicate` carries a user-facing message; every other variant is
/// an internal fault unless the calling use case handles it specially.
pub(crate) fn map_port(error: PortError) -> AppError {
    match error {
        PortError::Duplicate(message) => {
            AppError::Service(ServiceError::new(ErrorCode::Duplicate, message))
        }
        PortError::ActiveClaimConflict => AppError::internal(PortError::ActiveClaimConflict),
        PortError::Backend(error) => AppError::Internal(error),
    }
}

pub mod agents;
pub mod blocking;
pub mod comments;
pub mod features;
pub mod github;
pub mod issues;
pub mod labels;
pub mod passkeys;
pub mod projects;
pub mod queue;
pub mod relations;
pub mod sessions;
