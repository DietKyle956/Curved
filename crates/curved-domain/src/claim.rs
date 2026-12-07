//! Claim policy: leaving for `todo` or `backlog` clears the claim, an agent
//! claiming into `in_progress` takes it, and every other target keeps it.

use crate::status::{ActorType, Status};

pub fn next_claimed_by(
    actor: ActorType,
    agent: Option<&str>,
    to: Status,
    current: Option<&str>,
) -> Option<String> {
    if to == Status::Todo || to == Status::Backlog {
        return None;
    }
    if to == Status::InProgress && actor == ActorType::Agent {
        return agent.map(str::to_owned);
    }
    current.map(str::to_owned)
}
