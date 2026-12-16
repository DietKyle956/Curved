//! Process-level dependencies one CLI invocation needs.

use curved_domain::{ErrorCode, js_trim};

use crate::backend::CliBackend;
use crate::error::{CliError, CliResult};

const NO_AGENT_TOKEN_MESSAGE: &str = "no agent token: create an agent with \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token";

/// The agent token from the environment plus the selected data backend.
pub struct CliDeps<'a> {
    /// Raw `CURVED_AGENT_TOKEN`; validated by [`CliDeps::require_agent_token`].
    pub agent_token: String,
    /// Local PostgreSQL or remote HTTP backend, chosen by composition.
    pub backend: &'a dyn CliBackend,
}

impl CliDeps<'_> {
    /// The trimmed agent token, or `not_authenticated` when it is blank.
    pub fn require_agent_token(&self) -> CliResult<&str> {
        require_agent_token_value(&self.agent_token)
    }
}

pub(crate) fn require_agent_token_value(agent_token: &str) -> CliResult<&str> {
    let token = js_trim(agent_token);
    if token.is_empty() {
        return Err(missing_agent_token());
    }
    Ok(token)
}

pub(crate) fn missing_agent_token() -> CliError {
    CliError::Service {
        code: ErrorCode::NotAuthenticated.as_str().to_owned(),
        message: NO_AGENT_TOKEN_MESSAGE.to_owned(),
    }
}
