//! Move authority. The legal-edge gate runs first; this gate is strictly about
//! authority.

use crate::actors::actor_may_transition;
use crate::status::{ActorType, Status};

pub fn may_move(
    actor: ActorType,
    agent: Option<&str>,
    from: Status,
    to: Status,
    claimed_by: Option<&str>,
    is_spec: bool,
) -> bool {
    if actor == ActorType::Human {
        return true;
    }
    if actor == ActorType::Agent {
        if is_spec {
            return false;
        }
        // The claim edge is the one agent edge that requires an *unclaimed*
        // issue; every other edge requires ownership. Keeping the claim edge
        // out of the ownership branch makes `may_move` exactly the filter that
        // `allowed_transitions` applies.
        if from == Status::Todo && to == Status::InProgress {
            return agent.is_some() && claimed_by.is_none();
        }
        let agent_owns = match (agent, claimed_by) {
            (Some(agent), Some(claimed_by)) => agent == claimed_by,
            _ => false,
        };
        return agent_owns && actor_may_transition(ActorType::Agent, from, to, false);
    }
    if actor == ActorType::System {
        return false;
    }
    actor_may_transition(actor, from, to, is_spec)
}
