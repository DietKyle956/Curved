//! Credential verification shared by every transport adapter.

use curved_application::AppResult;
use curved_application::auth::AuthContext;
use curved_application::ports::Ports;
use curved_application::use_cases::agents;

use crate::constant_time_equal;

/// True when a non-empty configured UI token matches the presented token in
/// constant time. An empty configured token never authenticates a human.
pub fn ui_token_matches(presented: &str, configured: &str) -> bool {
    !configured.is_empty() && constant_time_equal(presented, configured)
}

/// Resolves a bearer token to its identity: a matching UI token is the human
/// operator, and anything else is looked up as an agent token.
pub async fn resolve_credential(
    ports: &dyn Ports,
    ui_token: &str,
    token: &str,
) -> AppResult<AuthContext> {
    if ui_token_matches(token, ui_token) {
        return Ok(AuthContext::human());
    }
    let store = ports.reader();
    let agent = agents::authenticate_agent(store.as_ref(), token).await?;
    Ok(AuthContext::agent(agent.name))
}
