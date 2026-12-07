//! Agent use cases. Ported from `src/application/agents.ts`.

use curved_domain::{CreatedAgent, ErrorCode, ServiceError, js_trim, validate_agent_name};

use crate::error::AppResult;
use crate::ports::{CreateAgentRecordInput, Store};
use crate::use_cases::map_port;

/// Creates an agent and returns its token exactly once. The token is never
/// recoverable afterwards; a lost token means a new agent identity.
pub async fn create_agent(store: &dyn Store, name: &str) -> AppResult<CreatedAgent> {
    let trimmed = validate_agent_name(name)?;
    let token = store.tokens().mint();
    let token_hash = store.tokens().hash(&token);
    let agent = store
        .agents()
        .create(CreateAgentRecordInput {
            name: trimmed,
            token_hash,
        })
        .await
        .map_err(map_port)?;
    Ok(CreatedAgent { agent, token })
}

/// Resolves a plaintext token to its agent. Blank and unknown tokens fail the
/// same way so a caller cannot tell which part was wrong.
pub async fn authenticate_agent(store: &dyn Store, token: &str) -> AppResult<curved_domain::Agent> {
    let trimmed = js_trim(token);
    if trimmed.is_empty() {
        return Err(
            ServiceError::new(ErrorCode::NotAuthenticated, "agent token is not valid").into(),
        );
    }
    let token_hash = store.tokens().hash(trimmed);
    let agent = store
        .agents()
        .find_by_token_hash(&token_hash)
        .await
        .map_err(map_port)?;
    let Some(agent) = agent else {
        return Err(
            ServiceError::new(ErrorCode::NotAuthenticated, "agent token is not valid").into(),
        );
    };
    Ok(agent)
}

/// Asserts an agent name exists before it is written to a claim column.
pub async fn ensure_agent_exists(store: &dyn Store, name: &str) -> AppResult<()> {
    let trimmed = js_trim(name);
    if store
        .agents()
        .find_by_name(trimmed)
        .await
        .map_err(map_port)?
        .is_none()
    {
        return Err(ServiceError::new(
            ErrorCode::NotFound,
            format!("agent \"{trimmed}\" not found"),
        )
        .into());
    }
    Ok(())
}
