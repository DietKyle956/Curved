//! Application error surface: the service-vs-internal split use cases return,
//! and the single foreign error adapters may raise across a port.

use std::error::Error;
use std::fmt;

use curved_domain::ServiceError;

/// A use-case result: either a domain service failure or an internal fault.
pub type AppResult<T> = Result<T, AppError>;

/// A use-case failure. `Service` carries a stable code and user-facing message;
/// `Internal` wraps an adapter or invariant failure that must become a 500.
#[derive(Debug)]
pub enum AppError {
    Service(ServiceError),
    Internal(Box<dyn Error + Send + Sync>),
}

impl AppError {
    /// Wraps a domain failure.
    pub fn service(error: ServiceError) -> Self {
        AppError::Service(error)
    }

    /// Wraps any internal failure, such as a port error the use case cannot map.
    pub fn internal<E>(error: E) -> Self
    where
        E: Into<Box<dyn Error + Send + Sync>>,
    {
        AppError::Internal(error.into())
    }

    /// The service error, when this is a domain failure.
    pub fn as_service(&self) -> Option<&ServiceError> {
        match self {
            AppError::Service(error) => Some(error),
            AppError::Internal(_) => None,
        }
    }
}

impl From<ServiceError> for AppError {
    fn from(error: ServiceError) -> Self {
        AppError::Service(error)
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // `ServiceError` displays its message only.
            AppError::Service(error) => error.fmt(f),
            AppError::Internal(error) => error.fmt(f),
        }
    }
}

impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            AppError::Service(error) => Some(error),
            AppError::Internal(error) => Some(error.as_ref()),
        }
    }
}

/// The only foreign error permitted to cross a port. Use cases map `Duplicate`
/// and `ActiveClaimConflict` to their service errors and everything else to
/// `AppError::Internal`.
#[derive(Debug)]
pub enum PortError {
    /// The write violated the one-active-claim-per-agent-per-project fence.
    ActiveClaimConflict,
    /// A unique constraint with a user-facing service message.
    Duplicate(String),
    /// Any other adapter failure.
    Backend(Box<dyn Error + Send + Sync>),
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PortError::ActiveClaimConflict => f.write_str("agent already holds an active claim"),
            PortError::Duplicate(message) => f.write_str(message),
            PortError::Backend(error) => error.fmt(f),
        }
    }
}

impl Error for PortError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            PortError::ActiveClaimConflict | PortError::Duplicate(_) => None,
            PortError::Backend(error) => Some(error.as_ref()),
        }
    }
}

impl From<Box<dyn Error + Send + Sync>> for PortError {
    fn from(error: Box<dyn Error + Send + Sync>) -> Self {
        PortError::Backend(error)
    }
}
