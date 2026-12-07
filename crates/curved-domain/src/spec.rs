//! Spec issues use a three-status graph: no backlog and no review. Every edge
//! is human-only; the actor matrix enforces that separately.

use crate::status::Status;
use crate::types::IssueRef;

pub const SPEC_TRANSITIONS: [(Status, &[Status]); 5] = [
    (Status::Backlog, &[]),
    (Status::Todo, &[Status::InProgress]),
    (Status::InProgress, &[Status::Todo, Status::Done]),
    (Status::InReview, &[]),
    (Status::Done, &[Status::Todo]),
];

/// Keys of the direct children that keep a spec out of Done.
pub fn unfinished_children(children: &[IssueRef]) -> Vec<String> {
    children
        .iter()
        .filter(|child| child.status != Status::Done)
        .map(|child| child.key.clone())
        .collect()
}

/// A sealed spec rejects new children and the reopening of any child.
pub fn is_sealed_spec(is_spec: bool, status: Status) -> bool {
    is_spec && status == Status::Done
}
