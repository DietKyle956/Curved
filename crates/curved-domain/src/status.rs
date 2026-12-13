//! Single contract for issue statuses, project statuses, priorities, event
//! kinds, and actor types. Every layer imports these values so stored strings
//! and compile-time types can never drift apart.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Issue statuses, in graph order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Backlog,
    Todo,
    InProgress,
    InReview,
    Done,
}

impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Status::Backlog => "backlog",
            Status::Todo => "todo",
            Status::InProgress => "in_progress",
            Status::InReview => "in_review",
            Status::Done => "done",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        STATUSES.into_iter().find(|status| status.as_str() == raw)
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Project statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    Backlog,
    Planned,
    InProgress,
    Paused,
    Completed,
    Canceled,
}

impl ProjectStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            ProjectStatus::Backlog => "backlog",
            ProjectStatus::Planned => "planned",
            ProjectStatus::InProgress => "in_progress",
            ProjectStatus::Paused => "paused",
            ProjectStatus::Completed => "completed",
            ProjectStatus::Canceled => "canceled",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        PROJECT_STATUSES
            .into_iter()
            .find(|status| status.as_str() == raw)
    }
}

impl fmt::Display for ProjectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Event kinds written to the issue timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Created,
    Status,
    Comment,
    Claim,
    Release,
    ReviewSubmitted,
    Blocked,
    Unblocked,
    Labels,
    Relation,
    Spec,
    Feature,
}

impl EventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            EventKind::Created => "created",
            EventKind::Status => "status",
            EventKind::Comment => "comment",
            EventKind::Claim => "claim",
            EventKind::Release => "release",
            EventKind::ReviewSubmitted => "review_submitted",
            EventKind::Blocked => "blocked",
            EventKind::Unblocked => "unblocked",
            EventKind::Labels => "labels",
            EventKind::Relation => "relation",
            EventKind::Spec => "spec",
            EventKind::Feature => "feature",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        EVENT_KINDS.into_iter().find(|kind| kind.as_str() == raw)
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Actor types recorded on events and used by the authority matrices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorType {
    Agent,
    Human,
    Git,
    System,
}

impl ActorType {
    pub const fn as_str(self) -> &'static str {
        match self {
            ActorType::Agent => "agent",
            ActorType::Human => "human",
            ActorType::Git => "git",
            ActorType::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        ACTOR_TYPES.into_iter().find(|actor| actor.as_str() == raw)
    }
}

impl fmt::Display for ActorType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Issue and project priorities: the integers 1 through 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Priority(u8);

impl Priority {
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for Priority {
    type Error = crate::error::ServiceError;

    fn try_from(raw: u8) -> Result<Self, Self::Error> {
        if (1..=4).contains(&raw) {
            Ok(Priority(raw))
        } else {
            Err(crate::error::ServiceError::new(
                crate::error::ErrorCode::Validation,
                format!("issue priority must be an integer between 1 and 4, got \"{raw}\""),
            ))
        }
    }
}

impl From<Priority> for u8 {
    fn from(value: Priority) -> u8 {
        value.0
    }
}

impl Serialize for Priority {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.0)
    }
}

impl<'de> Deserialize<'de> for Priority {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u8::deserialize(deserializer)?;
        Priority::try_from(raw).map_err(de::Error::custom)
    }
}

impl fmt::Display for Priority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

pub const STATUSES: [Status; 5] = [
    Status::Backlog,
    Status::Todo,
    Status::InProgress,
    Status::InReview,
    Status::Done,
];

pub const PROJECT_STATUSES: [ProjectStatus; 6] = [
    ProjectStatus::Backlog,
    ProjectStatus::Planned,
    ProjectStatus::InProgress,
    ProjectStatus::Paused,
    ProjectStatus::Completed,
    ProjectStatus::Canceled,
];

pub const PRIORITIES: [u8; 4] = [1, 2, 3, 4];

pub const EVENT_KINDS: [EventKind; 12] = [
    EventKind::Created,
    EventKind::Status,
    EventKind::Comment,
    EventKind::Claim,
    EventKind::Release,
    EventKind::ReviewSubmitted,
    EventKind::Blocked,
    EventKind::Unblocked,
    EventKind::Labels,
    EventKind::Relation,
    EventKind::Spec,
    EventKind::Feature,
];

pub const ACTOR_TYPES: [ActorType; 4] = [
    ActorType::Agent,
    ActorType::Human,
    ActorType::Git,
    ActorType::System,
];

pub const DEFAULT_STATUS: Status = Status::Backlog;
pub const DEFAULT_PROJECT_STATUS: ProjectStatus = ProjectStatus::Planned;
pub const DEFAULT_PRIORITY: Priority = Priority(3);

pub fn is_status(value: &str) -> bool {
    Status::parse(value).is_some()
}

pub fn is_project_status(value: &str) -> bool {
    ProjectStatus::parse(value).is_some()
}

pub fn is_priority(value: i64) -> bool {
    (1..=4).contains(&value)
}

pub fn is_actor_type(value: &str) -> bool {
    ActorType::parse(value).is_some()
}
