//! Pure domain rules for Curved: statuses, transitions, actors, claims, move
//! policy, specs, features, validation, and project keys.
//!
//! This crate performs no I/O and depends only on `serde`.

pub mod actors;
pub mod claim;
pub mod error;
pub mod features;
pub mod keys;
pub mod move_policy;
pub mod spec;
pub mod status;
pub mod transition;
pub mod types;
pub mod validation;

pub use actors::{
    ACTOR_TRANSITIONS, ResolvedContext, SPEC_ACTOR_TRANSITIONS, TransitionContext,
    actor_may_transition, allowed_transitions, may_change_relations, resolve_context,
    validate_actor,
};
pub use claim::next_claimed_by;
pub use error::{ErrorCode, ServiceError};
pub use features::{
    FEATURE_STATUSES, FEATURE_TRANSITIONS, FeatureStatus, allowed_feature_transitions,
    is_feature_status, is_legal_feature_transition,
};
pub use keys::{
    BRANCH_SLUG_MAX_LENGTH, ISSUE_KEY_IN_TEXT_PATTERN, ISSUE_KEY_PATTERN, IssueKey,
    PROJECT_KEY_PATTERN, ProjectKey, branch_name_for_issue, issue_key_from_text, parse_issue_key,
    parse_project_key,
};
pub use move_policy::may_move;
pub use spec::{SPEC_TRANSITIONS, is_sealed_spec, unfinished_children};
pub use status::{
    ACTOR_TYPES, ActorType, DEFAULT_PRIORITY, DEFAULT_PROJECT_STATUS, DEFAULT_STATUS, EVENT_KINDS,
    EventKind, PRIORITIES, PROJECT_STATUSES, Priority, ProjectStatus, STATUSES, Status,
    is_actor_type, is_priority, is_project_status, is_status,
};
pub use transition::{
    StatusEdge, TRANSITIONS, is_legal_transition, legal_edges, spec_legal_edges, transitions_for,
};
pub use types::{
    Agent, ByStatus, CreatedAgent, Feature, Issue, IssueEvent, IssueFeature, IssueMeta, IssueRef,
    IssueRelations, PasskeyDeviceType, PasskeySummary, Project, ProjectProgress,
    ProjectWithProgress, empty_meta, empty_progress,
};
pub use validation::{
    AGENT_NAME_MAX_LENGTH, BLOCKED_REASON_MAX_LENGTH, FEATURE_DESCRIPTION_MAX_LENGTH,
    FEATURE_TITLE_MAX_LENGTH, LABEL_NAME_MAX_LENGTH, PASSKEY_NICKNAME_MAX_LENGTH,
    PROJECT_DESCRIPTION_MAX_LENGTH, PROJECT_NAME_MAX_LENGTH, PROJECT_SUMMARY_MAX_LENGTH,
    TITLE_MAX_LENGTH, normalize_labels, validate_agent_name, validate_block_reason,
    validate_comment_body, validate_feature_description, validate_feature_number,
    validate_feature_status, validate_feature_title, validate_passkey_nickname, validate_priority,
    validate_project_date, validate_project_description, validate_project_key,
    validate_project_name, validate_project_priority, validate_project_status,
    validate_project_summary, validate_review_summary, validate_status, validate_title,
};

/// JavaScript `String.prototype.trim`: Unicode whitespace plus U+FEFF.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}')
}

/// JavaScript `String.prototype.length`: UTF-16 code units.
pub fn js_length(value: &str) -> usize {
    value.encode_utf16().count()
}
