//! The application boundary. Use cases depend only on these object-safe traits,
//! so no PostgreSQL types, SQL text, or driver knowledge leak into the
//! application layer. Adapters implement them.
//!
//! Mirrors `src/application/ports.ts` method for method.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use curved_domain::{
    ActorType, Agent, EventKind, FeatureStatus, IssueEvent, IssueMeta, IssueRef, PasskeyDeviceType,
    Priority, Project, ProjectStatus, ProjectWithProgress, Status,
};

use crate::error::AppError;

pub use crate::error::PortError;

// ---------------------------------------------------------------------------
// Project records and repository
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateProjectRecordInput {
    pub key: String,
    pub name: String,
    pub summary: String,
    pub description: String,
    pub status: ProjectStatus,
    pub priority: Option<Priority>,
    pub start_date: Option<String>,
    pub target_date: Option<String>,
}

/// Patch input: an absent field leaves the column alone, `Some(None)` clears a
/// nullable column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateProjectRecordInput {
    pub key: String,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub status: Option<ProjectStatus>,
    pub priority: Option<Option<Priority>>,
    pub start_date: Option<Option<String>>,
    pub target_date: Option<Option<String>>,
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListProjectsInput {
    pub include_archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteProjectInput {
    pub key: String,
}

#[async_trait]
pub trait ProjectRepository: Send + Sync {
    async fn create(
        &self,
        input: CreateProjectRecordInput,
    ) -> Result<ProjectWithProgress, PortError>;
    async fn list(&self, input: ListProjectsInput) -> Result<Vec<ProjectWithProgress>, PortError>;
    async fn find_by_key(&self, key: &str) -> Result<Option<Project>, PortError>;
    async fn find_with_progress_by_key(
        &self,
        key: &str,
    ) -> Result<Option<ProjectWithProgress>, PortError>;
    async fn update(
        &self,
        input: UpdateProjectRecordInput,
    ) -> Result<Option<ProjectWithProgress>, PortError>;
    /// Deletes the project and every row it owns: issues, timeline events,
    /// labels, label links, and blocking relations. False when the key is
    /// unknown.
    async fn delete(&self, input: DeleteProjectInput) -> Result<bool, PortError>;
}

// ---------------------------------------------------------------------------
// Issue records and repository
// ---------------------------------------------------------------------------

/// A stored issue row projected by the issue repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRecord {
    pub id: i32,
    pub project_id: i32,
    pub project_key: String,
    pub number: i32,
    pub key: String,
    pub title: String,
    pub description: String,
    pub status: Status,
    pub is_spec: bool,
    pub priority: Priority,
    pub parent_id: Option<i32>,
    pub parent_key: Option<String>,
    pub blocked_reason: Option<String>,
    pub claimed_by: Option<String>,
    pub feature_number: Option<i32>,
    pub feature_title: Option<String>,
    pub feature_status: Option<FeatureStatus>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The claim-relevant projection of an issue row locked for update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedIssueRecord {
    pub id: i32,
    pub key: String,
    pub project_key: String,
    pub status: Status,
    pub is_spec: bool,
    pub parent_id: Option<i32>,
    pub claimed_by: Option<String>,
    pub blocked_reason: Option<String>,
    pub feature_id: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateIssueRecordInput {
    pub project_key: String,
    pub title: String,
    pub description: String,
    pub status: Status,
    pub priority: Priority,
    pub parent_id: Option<i32>,
    pub is_spec: bool,
    pub feature_id: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListIssuesFilter {
    pub project: Option<String>,
    pub status: Option<Status>,
    pub feature: Option<i32>,
}

/// Patch fields: null leaves the column unchanged here; the use case has
/// already decided which fields to touch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateIssueFieldsInput {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub priority: Option<Priority>,
}

/// The identity returned when a field update matched a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IssueId {
    pub id: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateIssueSpecInput {
    pub id: i32,
    pub is_spec: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateIssueFeatureInput {
    pub id: i32,
    pub feature_id: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateIssueParentInput {
    pub id: i32,
    pub parent_id: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateIssueStatusInput {
    pub id: i32,
    pub status: Status,
    pub claimed_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockIssueInput {
    pub id: i32,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnblockIssueInput {
    pub id: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockClaimCandidateInput {
    pub project: Option<String>,
    pub agent: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimCandidate {
    pub id: i32,
    pub project_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveClaim {
    pub key: String,
    pub project_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListReadyFilter {
    pub project: Option<String>,
}

#[async_trait]
pub trait IssueRepository: Send + Sync {
    /// Allocates the next per-project number and inserts; null when the project
    /// key is unknown.
    async fn create(&self, input: CreateIssueRecordInput)
    -> Result<Option<IssueRecord>, PortError>;
    async fn find_by_id(&self, id: i32) -> Result<Option<IssueRecord>, PortError>;
    async fn find_by_key(&self, key: &str) -> Result<Option<IssueRecord>, PortError>;
    /// Direct children of an issue, ascending by number.
    async fn list_children(&self, parent_id: i32) -> Result<Vec<IssueRef>, PortError>;
    /// Locks the project row that serializes hierarchy mutations (reparenting
    /// and spec completion/reopening). False when the project key is unknown.
    async fn lock_project_hierarchy(&self, project_key: &str) -> Result<bool, PortError>;
    /// True when `candidate_id` is `ancestor_id` itself or lies in its subtree.
    async fn is_in_subtree(&self, ancestor_id: i32, candidate_id: i32) -> Result<bool, PortError>;
    async fn lock_by_key(&self, key: &str) -> Result<Option<LockedIssueRecord>, PortError>;
    async fn list(&self, filter: ListIssuesFilter) -> Result<Vec<IssueRecord>, PortError>;
    async fn update_fields(
        &self,
        input: UpdateIssueFieldsInput,
    ) -> Result<Option<IssueId>, PortError>;
    /// Sets the spec flag without touching status or history.
    async fn update_spec(&self, input: UpdateIssueSpecInput) -> Result<(), PortError>;
    /// Sets or clears the related feature; the use case has already checked it.
    async fn update_feature(&self, input: UpdateIssueFeatureInput) -> Result<(), PortError>;
    /// Sets or clears the parent without touching status or history.
    async fn update_parent(&self, input: UpdateIssueParentInput) -> Result<(), PortError>;
    /// Sets status and claim column; a one-active-claim-per-project fence
    /// violation becomes `PortError::ActiveClaimConflict`.
    async fn update_status(&self, input: UpdateIssueStatusInput) -> Result<(), PortError>;
    /// Sets status todo, clears the claim, and records the blocked reason in one
    /// statement.
    async fn block(&self, input: BlockIssueInput) -> Result<(), PortError>;
    /// Clears the blocked reason in one statement, leaving status and claim
    /// untouched.
    async fn unblock(&self, input: UnblockIssueInput) -> Result<(), PortError>;
    /// Locks the next claim candidate and skips rows locked elsewhere: todo,
    /// unblocked, no not-done blocker, in a non-archived project, in a project
    /// where the agent holds no active claim, priority then number then key
    /// order.
    async fn lock_claim_candidate(
        &self,
        input: LockClaimCandidateInput,
    ) -> Result<Option<ClaimCandidate>, PortError>;
    /// The agent's active claims: in progress or in review, one per project.
    async fn find_active_claims(&self, agent: &str) -> Result<Vec<ActiveClaim>, PortError>;
    /// Ready rows: todo, unblocked, no not-done blocker, in a non-archived
    /// project, priority/number/key order.
    async fn list_ready(&self, filter: ListReadyFilter) -> Result<Vec<IssueRecord>, PortError>;
}

// ---------------------------------------------------------------------------
// Feature records and repository
// ---------------------------------------------------------------------------

/// A project feature row, ordered by its per-project number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureRecord {
    pub id: i32,
    pub project_id: i32,
    pub project_key: String,
    pub number: i32,
    pub title: String,
    pub description: String,
    pub status: FeatureStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The status-bearing projection of a feature row locked for update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockedFeatureRecord {
    pub id: i32,
    pub status: FeatureStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateFeatureRecordInput {
    pub project_key: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListFeaturesFilter {
    pub project_key: String,
    pub status: Option<FeatureStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockFeatureByNumberInput {
    pub project_key: String,
    pub number: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateFeatureStatusInput {
    pub id: i32,
    pub status: FeatureStatus,
}

#[async_trait]
pub trait FeatureRepository: Send + Sync {
    /// Allocates `max(number) + 1` for the project and inserts, after locking
    /// the project row so concurrent creators serialize. Null when the key is
    /// unknown.
    async fn create(
        &self,
        input: CreateFeatureRecordInput,
    ) -> Result<Option<FeatureRecord>, PortError>;
    async fn list(&self, input: ListFeaturesFilter) -> Result<Vec<FeatureRecord>, PortError>;
    async fn find_by_number(
        &self,
        project_key: &str,
        number: i32,
    ) -> Result<Option<FeatureRecord>, PortError>;
    async fn lock_by_number(
        &self,
        input: LockFeatureByNumberInput,
    ) -> Result<Option<LockedFeatureRecord>, PortError>;
    /// Throws when the row vanished, so a lost race cannot look like success.
    async fn update_status(
        &self,
        input: UpdateFeatureStatusInput,
    ) -> Result<FeatureRecord, PortError>;
}

// ---------------------------------------------------------------------------
// Timeline events and issue meta
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendIssueEventInput {
    pub issue_id: i32,
    pub kind: EventKind,
    pub actor_type: ActorType,
    pub from_status: Option<Status>,
    pub to_status: Option<Status>,
    pub body: Option<String>,
}

#[async_trait]
pub trait IssueEventRepository: Send + Sync {
    async fn append(&self, input: AppendIssueEventInput) -> Result<IssueEvent, PortError>;
    async fn list(&self, issue_id: i32) -> Result<Vec<IssueEvent>, PortError>;
}

#[async_trait]
pub trait IssueMetaRepository: Send + Sync {
    /// At most two statements; every requested id is present; unknown ids are
    /// never queried.
    async fn load_for_ids(&self, issue_ids: &[i32]) -> Result<HashMap<i32, IssueMeta>, PortError>;
}

// ---------------------------------------------------------------------------
// Agents, labels, relations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateAgentRecordInput {
    pub name: String,
    pub token_hash: String,
}

#[async_trait]
pub trait AgentRepository: Send + Sync {
    /// Inserts an agent; a duplicate name becomes a `duplicate` service error.
    async fn create(&self, input: CreateAgentRecordInput) -> Result<Agent, PortError>;
    async fn find_by_token_hash(&self, token_hash: &str) -> Result<Option<Agent>, PortError>;
    async fn find_by_name(&self, name: &str) -> Result<Option<Agent>, PortError>;
    /// Serializes concurrent claims by one agent inside the current transaction.
    async fn acquire_claim_lock(&self, name: &str) -> Result<(), PortError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceLabelsInput {
    pub issue_id: i32,
    pub project_id: i32,
    pub names: Vec<String>,
}

#[async_trait]
pub trait LabelRepository: Send + Sync {
    /// Upserts the project's labels by name and replaces the issue's label set;
    /// no return value.
    async fn replace(&self, input: ReplaceLabelsInput) -> Result<(), PortError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelationInput {
    pub blocking_issue_id: i32,
    pub blocked_issue_id: i32,
}

#[async_trait]
pub trait RelationRepository: Send + Sync {
    /// Inserts the edge idempotently; true when a row was created.
    async fn add(&self, input: RelationInput) -> Result<bool, PortError>;
    /// Deletes the edge; true when a row was removed.
    async fn remove(&self, input: RelationInput) -> Result<bool, PortError>;
}

// ---------------------------------------------------------------------------
// Token codec
// ---------------------------------------------------------------------------

/// Mints a fresh agent token and hashes a presented one for lookup.
pub trait TokenCodec: Send + Sync {
    fn mint(&self) -> String;
    fn hash(&self, token: &str) -> String;
    /// Unprefixed opaque base64url nonce for cookies and challenge ids.
    fn mint_nonce(&self) -> String;
}

// ---------------------------------------------------------------------------
// Browser sessions
// ---------------------------------------------------------------------------

/// How a browser session was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMethod {
    Token,
    Passkey,
}

impl SessionMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            SessionMethod::Token => "token",
            SessionMethod::Passkey => "passkey",
        }
    }

    /// Parses the stored wire value; unknown values are a backend error.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "token" => Some(SessionMethod::Token),
            "passkey" => Some(SessionMethod::Passkey),
            _ => None,
        }
    }
}

/// A stored browser session; only the token hash is persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSessionRecord {
    pub token_hash: String,
    pub method: SessionMethod,
    pub credential_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateAuthSessionInput {
    pub token_hash: String,
    pub method: SessionMethod,
    pub credential_id: Option<String>,
    pub expires_at: DateTime<Utc>,
}

#[async_trait]
pub trait AuthSessionRepository: Send + Sync {
    async fn create(&self, input: CreateAuthSessionInput) -> Result<AuthSessionRecord, PortError>;
    /// Never returns expired rows.
    async fn find_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<AuthSessionRecord>, PortError>;
    async fn delete_by_token_hash(&self, token_hash: &str) -> Result<(), PortError>;
    async fn delete_expired(&self, now: DateTime<Utc>) -> Result<(), PortError>;
}

// ---------------------------------------------------------------------------
// WebAuthn challenges
// ---------------------------------------------------------------------------

/// The ceremony a stored WebAuthn challenge belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebAuthnChallengeKind {
    Registration,
    Authentication,
}

impl WebAuthnChallengeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            WebAuthnChallengeKind::Registration => "registration",
            WebAuthnChallengeKind::Authentication => "authentication",
        }
    }

    /// Parses the stored wire value; unknown values are a backend error.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "registration" => Some(WebAuthnChallengeKind::Registration),
            "authentication" => Some(WebAuthnChallengeKind::Authentication),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateWebAuthnChallengeInput {
    pub id: String,
    pub challenge: String,
    pub kind: WebAuthnChallengeKind,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumeWebAuthnChallengeInput {
    pub id: String,
    pub kind: WebAuthnChallengeKind,
    pub now: DateTime<Utc>,
}

#[async_trait]
pub trait WebAuthnChallengeRepository: Send + Sync {
    async fn create(&self, input: CreateWebAuthnChallengeInput) -> Result<(), PortError>;
    /// Atomic delete-and-return: null when the row is unknown, of another kind,
    /// or expired.
    async fn consume(
        &self,
        input: ConsumeWebAuthnChallengeInput,
    ) -> Result<Option<String>, PortError>;
    async fn delete_expired(&self, now: DateTime<Utc>) -> Result<(), PortError>;
}

// ---------------------------------------------------------------------------
// Passkeys
// ---------------------------------------------------------------------------

/// A stored WebAuthn credential: summary fields plus the verification material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyRecord {
    pub id: String,
    pub nickname: String,
    pub device_type: PasskeyDeviceType,
    pub backed_up: bool,
    /// RP ID that registered this credential; null for legacy rows.
    pub rp_id: Option<String>,
    pub public_key: Vec<u8>,
    pub counter: i64,
    pub transports: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatePasskeyInput {
    pub id: String,
    pub public_key: Vec<u8>,
    pub counter: i64,
    pub transports: Vec<String>,
    pub device_type: PasskeyDeviceType,
    pub backed_up: bool,
    pub nickname: String,
    pub rp_id: String,
}

#[async_trait]
pub trait PasskeyRepository: Send + Sync {
    /// Inserts a credential; a duplicate id becomes a `duplicate` service error.
    async fn create(&self, input: CreatePasskeyInput) -> Result<PasskeyRecord, PortError>;
    /// Every stored credential, including legacy and other-domain rows.
    async fn list(&self) -> Result<Vec<PasskeyRecord>, PortError>;
    /// Count of every stored credential, including legacy and other-domain rows.
    async fn count(&self) -> Result<i64, PortError>;
    /// Only credentials registered for the given RP ID.
    async fn list_for_rp_id(&self, rp_id: &str) -> Result<Vec<PasskeyRecord>, PortError>;
    async fn count_for_rp_id(&self, rp_id: &str) -> Result<i64, PortError>;
    async fn find_by_id(&self, id: &str) -> Result<Option<PasskeyRecord>, PortError>;
    /// Sets the counter and stamps `lastUsedAt` in one statement.
    async fn update_counter(&self, id: &str, counter: i64) -> Result<(), PortError>;
    /// True when a row was deleted.
    async fn delete(&self, id: &str) -> Result<bool, PortError>;
}

// ---------------------------------------------------------------------------
// Realtime event hub
// ---------------------------------------------------------------------------

/// A project-change callback handed to the hub.
pub type EventListener = Box<dyn Fn(i32) + Send + Sync>;

/// The returned teardown: calling it removes the listener.
pub type Unsubscribe = Box<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventHubStats {
    pub subscribers: usize,
    pub clients: usize,
}

/// Fan-out of project changes to in-process subscribers, backed by
/// LISTEN/NOTIFY.
#[async_trait]
pub trait EventHub: Send + Sync {
    async fn subscribe(&self, listener: EventListener) -> Result<Unsubscribe, PortError>;
    fn stats(&self) -> EventHubStats;
    async fn close(&self);
}

// ---------------------------------------------------------------------------
// WebAuthn engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebAuthnConfig {
    pub rp_id: String,
    pub origins: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationOptions {
    pub options: serde_json::Value,
    pub challenge: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticationOptions {
    pub options: serde_json::Value,
    pub challenge: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationVerification {
    pub verified: bool,
    pub credential_id: String,
    pub public_key: Vec<u8>,
    pub counter: i64,
    pub transports: Vec<String>,
    pub device_type: PasskeyDeviceType,
    pub backed_up: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticationVerification {
    pub verified: bool,
    pub new_counter: i64,
}

/// The WebAuthn ceremony port. The adapter owns option generation and
/// stateless response verification; use cases only orchestrate challenge
/// storage and session creation around it.
#[async_trait]
pub trait WebAuthnEngine: Send + Sync {
    async fn registration_options(
        &self,
        config: &WebAuthnConfig,
        exclude: &[PasskeyRecord],
    ) -> Result<RegistrationOptions, AppError>;
    async fn verify_registration(
        &self,
        config: &WebAuthnConfig,
        response: &serde_json::Value,
        challenge: &str,
    ) -> Result<RegistrationVerification, AppError>;
    async fn authentication_options(
        &self,
        config: &WebAuthnConfig,
        allow: &[PasskeyRecord],
    ) -> Result<AuthenticationOptions, AppError>;
    async fn verify_authentication(
        &self,
        config: &WebAuthnConfig,
        response: &serde_json::Value,
        challenge: &str,
        credential: &PasskeyRecord,
    ) -> Result<AuthenticationVerification, AppError>;
}

// ---------------------------------------------------------------------------
// Aggregates
// ---------------------------------------------------------------------------

/// Every repository bound to one connection or transaction.
pub trait Store: Send + Sync {
    fn projects(&self) -> &dyn ProjectRepository;
    fn issues(&self) -> &dyn IssueRepository;
    fn features(&self) -> &dyn FeatureRepository;
    fn events(&self) -> &dyn IssueEventRepository;
    fn meta(&self) -> &dyn IssueMetaRepository;
    fn agents(&self) -> &dyn AgentRepository;
    fn labels(&self) -> &dyn LabelRepository;
    fn relations(&self) -> &dyn RelationRepository;
    fn tokens(&self) -> &dyn TokenCodec;
    fn passkeys(&self) -> &dyn PasskeyRepository;
    fn sessions(&self) -> &dyn AuthSessionRepository;
    fn challenges(&self) -> &dyn WebAuthnChallengeRepository;
}

/// Ports bound to a single database transaction. No `begin`, so a nested
/// transaction cannot type-check.
#[async_trait]
pub trait TransactionStore: Store {
    async fn commit(self: Box<Self>) -> Result<(), PortError>;
    async fn rollback(self: Box<Self>);
}

/// Ports as seen by the outside world: a reader store, transaction begin, and
/// the process-wide hub and WebAuthn engine.
#[async_trait]
pub trait Ports: Send + Sync {
    fn reader(&self) -> Box<dyn Store>;
    async fn begin(&self) -> Result<Box<dyn TransactionStore>, PortError>;
    fn hub(&self) -> Option<&dyn EventHub>;
    fn webauthn(&self) -> &dyn WebAuthnEngine;
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time proof that every port is dyn-compatible and that a
    // transaction can be committed or rolled back through its boxed trait
    // object, as the adapters and use cases require.
    #[allow(clippy::too_many_arguments)]
    fn _assert_object_safe(
        _projects: &dyn ProjectRepository,
        _issues: &dyn IssueRepository,
        _features: &dyn FeatureRepository,
        _events: &dyn IssueEventRepository,
        _meta: &dyn IssueMetaRepository,
        _agents: &dyn AgentRepository,
        _labels: &dyn LabelRepository,
        _relations: &dyn RelationRepository,
        _tokens: &dyn TokenCodec,
        _sessions: &dyn AuthSessionRepository,
        _challenges: &dyn WebAuthnChallengeRepository,
        _passkeys: &dyn PasskeyRepository,
        _hub: &dyn EventHub,
        _webauthn: &dyn WebAuthnEngine,
        _store: &dyn Store,
        _ports: &dyn Ports,
    ) {
    }

    fn _assert_transaction_send(tx: Box<dyn TransactionStore>) {
        let _future = async move {
            let _ = tx.commit().await;
        };
    }
}
