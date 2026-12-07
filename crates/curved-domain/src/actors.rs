//! Actor authority matrices, the read-model transition derivation, and actor
//! context resolution.

use crate::error::{ErrorCode, ServiceError};
use crate::js_trim;
use crate::status::{ActorType, Status};
use crate::transition::{StatusEdge, transitions_for};

const HUMAN_EDGES: [StatusEdge; 8] = [
    (Status::Backlog, Status::Todo),
    (Status::Todo, Status::Backlog),
    (Status::Todo, Status::InProgress),
    (Status::InProgress, Status::Todo),
    (Status::InProgress, Status::InReview),
    (Status::InReview, Status::Done),
    (Status::InReview, Status::InProgress),
    (Status::Done, Status::Todo),
];

const AGENT_EDGES: [StatusEdge; 3] = [
    (Status::Todo, Status::InProgress),
    (Status::InProgress, Status::InReview),
    (Status::InProgress, Status::Todo),
];

const GIT_EDGES: [StatusEdge; 2] = [
    (Status::InProgress, Status::InReview),
    (Status::InReview, Status::Done),
];

const SPEC_HUMAN_EDGES: [StatusEdge; 4] = [
    (Status::Todo, Status::InProgress),
    (Status::InProgress, Status::Todo),
    (Status::InProgress, Status::Done),
    (Status::Done, Status::Todo),
];

/// Which legal edges each actor may take. Ownership is a separate precondition
/// for agents (see [`allowed_transitions`]).
pub const ACTOR_TRANSITIONS: [(ActorType, &[StatusEdge]); 4] = [
    (ActorType::Human, &HUMAN_EDGES),
    (ActorType::Agent, &AGENT_EDGES),
    (ActorType::Git, &GIT_EDGES),
    (ActorType::System, &[]),
];

/// Spec edges are human-only: agents and git never move a spec, and the system
/// actor never moves anything.
pub const SPEC_ACTOR_TRANSITIONS: [(ActorType, &[StatusEdge]); 4] = [
    (ActorType::Human, &SPEC_HUMAN_EDGES),
    (ActorType::Agent, &[]),
    (ActorType::Git, &[]),
    (ActorType::System, &[]),
];

pub fn actor_may_transition(actor: ActorType, from: Status, to: Status, is_spec: bool) -> bool {
    let matrix = if is_spec {
        &SPEC_ACTOR_TRANSITIONS
    } else {
        &ACTOR_TRANSITIONS
    };
    matrix
        .iter()
        .find(|(entry, _)| *entry == actor)
        .map(|(_, edges)| edges.contains(&(from, to)))
        .unwrap_or(false)
}

/// Blocking relations are planning metadata: both humans and agents may manage
/// them. The git and system actors may not.
pub fn may_change_relations(actor: ActorType) -> bool {
    matches!(actor, ActorType::Human | ActorType::Agent)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionContext<'a> {
    pub actor: ActorType,
    pub agent: Option<&'a str>,
    pub claimed_by: Option<&'a str>,
    pub is_spec: bool,
}

/// The legal successors of `from` that this actor may actually take now.
pub fn allowed_transitions(from: Status, context: TransitionContext<'_>) -> Vec<Status> {
    let is_spec = context.is_spec;
    let agent = context.agent;
    let claimed_by = context.claimed_by;
    let agent_owns = match (agent, claimed_by) {
        (Some(agent), Some(claimed_by)) => agent == claimed_by,
        _ => false,
    };

    transitions_for(from, is_spec)
        .iter()
        .copied()
        .filter(|to| {
            if !is_spec && context.actor == ActorType::Agent {
                if from == Status::Todo && *to == Status::InProgress {
                    return agent.is_some() && claimed_by.is_none();
                }
                return agent_owns && actor_may_transition(ActorType::Agent, from, *to, false);
            }
            actor_may_transition(context.actor, from, *to, is_spec)
        })
        .collect()
}

/// Who is reading an issue. `actor` defaults to `human`; `agent` names the
/// agent identity and is only valid alongside `actor: "agent"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedContext {
    pub actor: ActorType,
    pub agent: Option<String>,
}

pub fn resolve_context(
    actor: Option<&str>,
    agent: Option<&str>,
) -> Result<ResolvedContext, ServiceError> {
    let actor = validate_actor(actor.unwrap_or("human"))?;
    let Some(agent) = agent else {
        return Ok(ResolvedContext { actor, agent: None });
    };
    let agent = js_trim(agent);
    if agent.is_empty() {
        return Err(ServiceError::new(
            ErrorCode::Validation,
            "agent identity must not be empty",
        ));
    }
    if actor != ActorType::Agent {
        return Err(ServiceError::new(
            ErrorCode::Validation,
            format!(
                "agent identity \"{agent}\" requires actor \"agent\", got \"{}\"",
                actor.as_str()
            ),
        ));
    }
    Ok(ResolvedContext {
        actor,
        agent: Some(agent.to_owned()),
    })
}

pub fn validate_actor(raw: &str) -> Result<ActorType, ServiceError> {
    ActorType::parse(raw).ok_or_else(|| {
        ServiceError::new(
            ErrorCode::Validation,
            format!("actor type \"{raw}\" must be one of: agent, human, git, system"),
        )
    })
}
