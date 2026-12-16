//! Shared identity and authorization context for every transport adapter.

use curved_domain::{ActorType, ErrorCode, ServiceError};

use crate::error::{AppError, AppResult};

/// The public identity attached to every authenticated request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub kind: ActorType,
    pub name: Option<String>,
}

impl Actor {
    /// The wire string: `human` or `agent`.
    pub const fn type_name(&self) -> &'static str {
        self.kind.as_str()
    }
}

/// The resolved request identity plus the service-layer context it maps to.
/// `agent_name` is only set for agent requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    pub actor: Actor,
    pub service_actor: ActorType,
    pub agent_name: Option<String>,
}

impl AuthContext {
    /// The single human operator, whether resolved from the UI token or a
    /// session cookie.
    pub fn human() -> Self {
        AuthContext {
            actor: Actor {
                kind: ActorType::Human,
                name: None,
            },
            service_actor: ActorType::Human,
            agent_name: None,
        }
    }

    /// An authenticated agent identity.
    pub fn agent(name: String) -> Self {
        AuthContext {
            actor: Actor {
                kind: ActorType::Agent,
                name: Some(name.clone()),
            },
            service_actor: ActorType::Agent,
            agent_name: Some(name),
        }
    }

    /// Rejects every non-human actor with the Node error text.
    pub fn require_human(&self) -> AppResult<()> {
        if self.actor.kind != ActorType::Human {
            return Err(humans_only());
        }
        Ok(())
    }

    /// Rejects every non-agent actor and returns the agent name.
    pub fn require_agent(&self) -> AppResult<String> {
        if self.actor.kind == ActorType::Agent
            && let Some(name) = &self.agent_name
        {
            return Ok(name.clone());
        }
        Err(agents_only())
    }
}

fn humans_only() -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::ForbiddenTransition,
        "this action is restricted to humans",
    ))
}

fn agents_only() -> AppError {
    AppError::Service(ServiceError::new(
        ErrorCode::ForbiddenTransition,
        "this action is restricted to agents",
    ))
}
