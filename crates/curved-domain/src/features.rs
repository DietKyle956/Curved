//! The closed three-state feature graph: `planned`, `in_progress`, `done`.
//! The service layer decides who may move a feature; this module only owns the
//! edges.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureStatus {
    Planned,
    InProgress,
    Done,
}

impl FeatureStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            FeatureStatus::Planned => "planned",
            FeatureStatus::InProgress => "in_progress",
            FeatureStatus::Done => "done",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        FEATURE_STATUSES
            .into_iter()
            .find(|status| status.as_str() == raw)
    }
}

impl fmt::Display for FeatureStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub const FEATURE_STATUSES: [FeatureStatus; 3] = [
    FeatureStatus::Planned,
    FeatureStatus::InProgress,
    FeatureStatus::Done,
];

pub const FEATURE_TRANSITIONS: [(FeatureStatus, &[FeatureStatus]); 3] = [
    (FeatureStatus::Planned, &[FeatureStatus::InProgress]),
    (
        FeatureStatus::InProgress,
        &[FeatureStatus::Planned, FeatureStatus::Done],
    ),
    (FeatureStatus::Done, &[FeatureStatus::InProgress]),
];

pub fn is_feature_status(value: &str) -> bool {
    FeatureStatus::parse(value).is_some()
}

pub fn is_legal_feature_transition(from: FeatureStatus, to: FeatureStatus) -> bool {
    allowed_feature_transitions(from).contains(&to)
}

pub fn allowed_feature_transitions(from: FeatureStatus) -> &'static [FeatureStatus] {
    FEATURE_TRANSITIONS
        .iter()
        .find(|(status, _)| *status == from)
        .map(|(_, successors)| *successors)
        .unwrap_or(&[])
}
