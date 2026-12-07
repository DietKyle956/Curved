//! The complete legal status graphs. No adapter may add an edge.

use crate::spec::SPEC_TRANSITIONS;
use crate::status::{STATUSES, Status};

/// Legal status edges for a regular issue.
pub const TRANSITIONS: [(Status, &[Status]); 5] = [
    (Status::Backlog, &[Status::Todo]),
    (Status::Todo, &[Status::Backlog, Status::InProgress]),
    (Status::InProgress, &[Status::Todo, Status::InReview]),
    (Status::InReview, &[Status::Done, Status::InProgress]),
    (Status::Done, &[Status::Todo]),
];

pub type StatusEdge = (Status, Status);

/// The successors of `from` in the graph for that issue kind.
pub fn transitions_for(from: Status, is_spec: bool) -> &'static [Status] {
    let table: &[(Status, &'static [Status])] = if is_spec {
        &SPEC_TRANSITIONS
    } else {
        &TRANSITIONS
    };
    table
        .iter()
        .find(|(status, _)| *status == from)
        .map(|(_, successors)| *successors)
        .unwrap_or(&[])
}

/// Every legal regular edge, in graph order.
pub fn legal_edges() -> Vec<StatusEdge> {
    let mut edges = Vec::new();
    for from in STATUSES {
        for to in transitions_for(from, false) {
            edges.push((from, *to));
        }
    }
    edges
}

/// Every legal spec edge, in graph order.
pub fn spec_legal_edges() -> Vec<StatusEdge> {
    let mut edges = Vec::new();
    for from in STATUSES {
        for to in transitions_for(from, true) {
            edges.push((from, *to));
        }
    }
    edges
}

pub fn is_legal_transition(from: Status, to: Status, is_spec: bool) -> bool {
    transitions_for(from, is_spec).contains(&to)
}
