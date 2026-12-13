//! Shared domain records. Field declaration order matches `src/domain/types.ts`
//! because CLI golden output preserves JSON object order.

use serde::{Deserialize, Serialize};

use crate::features::FeatureStatus;
use crate::status::{ActorType, EventKind, Priority, ProjectStatus, Status};

/// The feature an issue is related to, as carried on the issue payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueFeature {
    pub number: i32,
    pub title: String,
    pub status: FeatureStatus,
}

/// The realtime payload's issue shape. `allowed_transitions` is derived per
/// reader and never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub id: i32,
    pub key: String,
    pub project_id: i32,
    pub project_key: String,
    pub number: i32,
    pub title: String,
    pub description: String,
    pub status: Status,
    /// True for a planning spec: human-only moves and no agent claims.
    pub is_spec: bool,
    /// Transitions the reading actor may take from `status` right now.
    pub allowed_transitions: Vec<Status>,
    pub priority: Priority,
    pub parent_id: Option<i32>,
    /// Key of the parent issue, or `None` at the top level.
    pub parent_key: Option<String>,
    pub blocked_reason: Option<String>,
    pub claimed_by: Option<String>,
    /// Label names in ascending order.
    pub labels: Vec<String>,
    /// Issue keys in ascending order; `blocks` points out, `blocked_by` in.
    pub relations: IssueRelations,
    /// The feature this issue is related to; absent when no link is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature: Option<IssueFeature>,
    pub created_at: String,
    pub updated_at: String,
}

/// A direct child issue, as listed on its parent's timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueRef {
    pub key: String,
    pub title: String,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: i32,
    pub key: String,
    pub name: String,
    pub summary: String,
    pub description: String,
    pub status: ProjectStatus,
    pub priority: Option<Priority>,
    pub start_date: Option<String>,
    pub target_date: Option<String>,
    pub archived_at: Option<String>,
    pub next_number: i32,
    pub created_at: String,
    pub updated_at: String,
}

/// The five issue-status counters, always all present.
///
/// The wire keys are the issue-status strings themselves (`in_progress`,
/// `in_review`), so this type keeps its field names rather than camel-casing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ByStatus {
    pub backlog: i64,
    pub todo: i64,
    pub in_progress: i64,
    pub in_review: i64,
    pub done: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectProgress {
    pub total: i64,
    pub done: i64,
    pub by_status: ByStatus,
}

/// A project with its progress appended, so JSON key order matches TS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectWithProgress {
    pub id: i32,
    pub key: String,
    pub name: String,
    pub summary: String,
    pub description: String,
    pub status: ProjectStatus,
    pub priority: Option<Priority>,
    pub start_date: Option<String>,
    pub target_date: Option<String>,
    pub archived_at: Option<String>,
    pub next_number: i32,
    pub created_at: String,
    pub updated_at: String,
    pub progress: ProjectProgress,
}

impl ProjectWithProgress {
    pub fn new(project: Project, progress: ProjectProgress) -> Self {
        ProjectWithProgress {
            id: project.id,
            key: project.key,
            name: project.name,
            summary: project.summary,
            description: project.description,
            status: project.status,
            priority: project.priority,
            start_date: project.start_date,
            target_date: project.target_date,
            archived_at: project.archived_at,
            next_number: project.next_number,
            created_at: project.created_at,
            updated_at: project.updated_at,
            progress,
        }
    }
}

/// One entry in a project's numbered feature plan (F1, F2, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Feature {
    pub id: i32,
    pub project_id: i32,
    pub project_key: String,
    pub number: i32,
    pub title: String,
    pub description: String,
    pub status: FeatureStatus,
    /// Transitions a human may take from `status` right now.
    pub allowed_transitions: Vec<FeatureStatus>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: i32,
    pub name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedAgent {
    pub agent: Agent,
    pub token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PasskeyDeviceType {
    SingleDevice,
    MultiDevice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeySummary {
    pub id: String,
    pub nickname: String,
    pub device_type: PasskeyDeviceType,
    pub backed_up: bool,
    /// RP ID that registered this credential; `None` for legacy rows.
    pub rp_id: Option<String>,
    /// True when the credential can be used for sign-in on the current domain.
    pub usable: bool,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueEvent {
    pub id: i64,
    pub issue_id: i32,
    pub kind: EventKind,
    pub actor_type: ActorType,
    pub from_status: Option<Status>,
    pub to_status: Option<Status>,
    pub body: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueRelations {
    pub blocks: Vec<String>,
    pub blocked_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueMeta {
    pub labels: Vec<String>,
    pub relations: IssueRelations,
}

pub fn empty_progress() -> ProjectProgress {
    ProjectProgress {
        total: 0,
        done: 0,
        by_status: ByStatus::default(),
    }
}

/// Fresh arrays every call, so callers may fill them without aliasing.
pub fn empty_meta() -> IssueMeta {
    IssueMeta {
        labels: Vec::new(),
        relations: IssueRelations::default(),
    }
}
