//! Stable, machine-readable failure surface for the domain and every adapter.

use std::fmt;

/// The closed set of public error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    Validation,
    NotFound,
    IllegalTransition,
    ForbiddenTransition,
    AgentBusy,
    NoReadyIssue,
    Duplicate,
    NotAuthenticated,
    WebhookNotConfigured,
}

impl ErrorCode {
    /// Every code, in the canonical order from the TypeScript contract.
    pub const ALL: [ErrorCode; 9] = [
        ErrorCode::Validation,
        ErrorCode::NotFound,
        ErrorCode::IllegalTransition,
        ErrorCode::ForbiddenTransition,
        ErrorCode::AgentBusy,
        ErrorCode::NoReadyIssue,
        ErrorCode::Duplicate,
        ErrorCode::NotAuthenticated,
        ErrorCode::WebhookNotConfigured,
    ];

    /// The lower-snake-case wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Validation => "validation",
            ErrorCode::NotFound => "not_found",
            ErrorCode::IllegalTransition => "illegal_transition",
            ErrorCode::ForbiddenTransition => "forbidden_transition",
            ErrorCode::AgentBusy => "agent_busy",
            ErrorCode::NoReadyIssue => "no_ready_issue",
            ErrorCode::Duplicate => "duplicate",
            ErrorCode::NotAuthenticated => "not_authenticated",
            ErrorCode::WebhookNotConfigured => "webhook_not_configured",
        }
    }

    /// Parses a wire string, accepting only the nine contract codes.
    pub fn parse(raw: &str) -> Option<Self> {
        ErrorCode::ALL.into_iter().find(|code| code.as_str() == raw)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failure with a stable code and a human-readable message. The message is
/// API: adapters render it verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceError {
    pub code: ErrorCode,
    pub message: String,
}

impl ServiceError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ServiceError {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ServiceError {}
