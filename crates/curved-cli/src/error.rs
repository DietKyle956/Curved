//! The CLI's own failure surface: usage mistakes, service errors from the
//! application layer, and everything else.

use std::fmt;

use curved_application::AppError;

/// A CLI failure. `Usage` renders the global usage block and exits 2; `Service`
/// and `Other` exit 1. The process layer owns rendering and exit codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    /// A malformed invocation: bad command, missing argument, unknown flag.
    Usage(String),
    /// A domain service failure with a stable code and user-facing message.
    Service { code: String, message: String },
    /// Any other failure, printed verbatim.
    Other(String),
}

/// Result alias for CLI entry points.
pub type CliResult<T> = Result<T, CliError>;

impl From<AppError> for CliError {
    fn from(error: AppError) -> Self {
        match error.as_service() {
            Some(service) => CliError::Service {
                code: service.code.as_str().to_owned(),
                message: service.message.clone(),
            },
            None => CliError::Other(error.to_string()),
        }
    }
}

impl From<std::io::Error> for CliError {
    fn from(error: std::io::Error) -> Self {
        CliError::Other(error.to_string())
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Usage(message) | CliError::Other(message) => f.write_str(message),
            CliError::Service { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

impl std::error::Error for CliError {}
