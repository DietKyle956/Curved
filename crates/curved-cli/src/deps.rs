//! Process-level dependencies one CLI invocation needs.

use curved_application::ports::Ports;
use curved_domain::{ErrorCode, js_trim};

use crate::error::{CliError, CliResult};

/// The agent token from the environment plus the lazily opened ports.
pub struct CliDeps<'a> {
    /// Raw `CURVED_AGENT_TOKEN`; validated by [`CliDeps::require_agent_token`].
    pub agent_token: String,
    /// Ports for command implementations; never touched on help paths.
    pub ports: &'a dyn Ports,
    /// The one runtime the process owns; command implementations block on it.
    pub runtime: &'a tokio::runtime::Runtime,
}

impl CliDeps<'_> {
    /// The trimmed agent token, or `not_authenticated` when it is blank.
    pub fn require_agent_token(&self) -> CliResult<&str> {
        let token = js_trim(&self.agent_token);
        if token.is_empty() {
            return Err(CliError::Service {
                code: ErrorCode::NotAuthenticated.as_str().to_owned(),
                message: "no agent token: create an agent with \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token"
                    .to_owned(),
            });
        }
        Ok(token)
    }
}
