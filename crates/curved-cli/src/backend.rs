//! The CLI's data operations behind one transport-neutral interface.
//!
//! Every command keeps its argument parsing, usage errors, and output
//! rendering; the backend owns whether an operation goes to PostgreSQL directly
//! (`LocalBackend`) or through the HTTP API (`RemoteBackend`).

use tokio::runtime::Runtime;

use curved_application::ports::Ports;
use curved_application::use_cases::agents::{authenticate_agent, create_agent};
use curved_application::use_cases::blocking::{
    BlockIssueInput, UnblockIssueInput, block_issue, unblock_issue,
};
use curved_application::use_cases::comments::{CommentInput, comment_on_issue};
use curved_application::use_cases::features::{
    CreateFeatureInput, ListFeaturesInput, MoveFeatureInput, create_feature, list_features,
    move_feature,
};
use curved_application::use_cases::issues::{
    CreateIssueInput, IssueTimeline, ListIssuesOptions, MoveIssueInput, UpdateIssueInput,
    create_issue, get_issue, get_issue_timeline, list_issues, move_issue, update_issue,
};
use curved_application::use_cases::labels::{SetIssueLabelsInput, set_issue_labels};
use curved_application::use_cases::projects::{
    CreateProjectInput, DeleteProjectInput, DeletedProject, ListProjectsOptions,
    UpdateProjectInput, create_project, delete_project, get_project, list_projects, update_project,
};
use curved_application::use_cases::queue::{
    ClaimNextOptions, ListReadyOptions, ReadyQueue, ReleaseClaimInput, SubmitForReviewInput,
    claim_next, list_ready, release_claim, submit_for_review,
};
use curved_application::use_cases::relations::{
    AddRelationInput, RemoveRelationInput, add_relation, remove_relation,
};
use curved_domain::{CreatedAgent, Feature, Issue, IssueEvent, ProjectWithProgress};

use crate::deps::require_agent_token_value;
use crate::error::CliResult;

/// Every data operation the CLI performs, independent of its transport.
pub trait CliBackend {
    fn authenticate_agent(&self) -> CliResult<String>;
    fn create_agent(&self, name: &str) -> CliResult<CreatedAgent>;

    fn create_project(&self, input: CreateProjectInput) -> CliResult<ProjectWithProgress>;
    fn list_projects(
        &self,
        options: Option<ListProjectsOptions>,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<Vec<ProjectWithProgress>>;
    fn get_project(
        &self,
        key: &str,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<ProjectWithProgress>;
    fn update_project(&self, input: UpdateProjectInput) -> CliResult<ProjectWithProgress>;
    fn delete_project(&self, input: DeleteProjectInput) -> CliResult<DeletedProject>;

    fn create_issue(&self, input: CreateIssueInput) -> CliResult<Issue>;
    fn list_issues(
        &self,
        options: Option<ListIssuesOptions>,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<Vec<Issue>>;
    fn get_issue_timeline(
        &self,
        key: &str,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<IssueTimeline>;
    fn get_issue_for_branch(&self, key: &str) -> CliResult<Issue>;
    fn update_issue(&self, input: UpdateIssueInput) -> CliResult<Issue>;
    fn move_issue(&self, input: MoveIssueInput) -> CliResult<Issue>;

    fn comment_on_issue(&self, input: CommentInput) -> CliResult<IssueEvent>;
    fn set_issue_labels(&self, input: SetIssueLabelsInput) -> CliResult<Issue>;
    fn block_issue(&self, input: BlockIssueInput) -> CliResult<Issue>;
    fn unblock_issue(&self, input: UnblockIssueInput) -> CliResult<Issue>;
    fn add_relation(&self, input: AddRelationInput) -> CliResult<Issue>;
    fn remove_relation(&self, input: RemoveRelationInput) -> CliResult<Issue>;

    fn create_feature(&self, input: CreateFeatureInput) -> CliResult<Feature>;
    fn list_features(
        &self,
        input: ListFeaturesInput,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<Vec<Feature>>;
    fn move_feature(&self, input: MoveFeatureInput) -> CliResult<Feature>;

    fn list_ready(
        &self,
        options: &ListReadyOptions,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<ReadyQueue>;
    fn claim_next(&self, options: &ClaimNextOptions, agent: &str) -> CliResult<Issue>;
    fn submit_for_review(&self, input: SubmitForReviewInput) -> CliResult<Issue>;
    fn release_claim(&self, input: ReleaseClaimInput) -> CliResult<Issue>;
}

/// Direct PostgreSQL backend, using the same use cases as the HTTP and MCP
/// adapters.
pub struct LocalBackend<'a> {
    ports: &'a dyn Ports,
    runtime: &'a Runtime,
    agent_token: String,
}

impl<'a> LocalBackend<'a> {
    pub fn new(ports: &'a dyn Ports, runtime: &'a Runtime, agent_token: String) -> Self {
        Self {
            ports,
            runtime,
            agent_token,
        }
    }
}

impl CliBackend for LocalBackend<'_> {
    fn authenticate_agent(&self) -> CliResult<String> {
        let token = require_agent_token_value(&self.agent_token)?;
        let store = self.ports.reader();
        let agent = self
            .runtime
            .block_on(authenticate_agent(store.as_ref(), token))?;
        Ok(agent.name)
    }

    fn create_agent(&self, name: &str) -> CliResult<CreatedAgent> {
        let store = self.ports.reader();
        Ok(self.runtime.block_on(create_agent(store.as_ref(), name))?)
    }

    fn create_project(&self, input: CreateProjectInput) -> CliResult<ProjectWithProgress> {
        let store = self.ports.reader();
        Ok(self
            .runtime
            .block_on(create_project(store.as_ref(), input))?)
    }

    fn list_projects(
        &self,
        options: Option<ListProjectsOptions>,
        _actor: Option<&str>,
        _agent: Option<&str>,
    ) -> CliResult<Vec<ProjectWithProgress>> {
        let store = self.ports.reader();
        Ok(self
            .runtime
            .block_on(list_projects(store.as_ref(), options))?)
    }

    fn get_project(
        &self,
        key: &str,
        _actor: Option<&str>,
        _agent: Option<&str>,
    ) -> CliResult<ProjectWithProgress> {
        let store = self.ports.reader();
        Ok(self.runtime.block_on(get_project(store.as_ref(), key))?)
    }

    fn update_project(&self, input: UpdateProjectInput) -> CliResult<ProjectWithProgress> {
        Ok(self.runtime.block_on(update_project(self.ports, input))?)
    }

    fn delete_project(&self, input: DeleteProjectInput) -> CliResult<DeletedProject> {
        Ok(self.runtime.block_on(delete_project(self.ports, input))?)
    }

    fn create_issue(&self, input: CreateIssueInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(create_issue(self.ports, input))?)
    }

    fn list_issues(
        &self,
        options: Option<ListIssuesOptions>,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<Vec<Issue>> {
        let store = self.ports.reader();
        Ok(self
            .runtime
            .block_on(list_issues(store.as_ref(), options, actor, agent))?)
    }

    fn get_issue_timeline(
        &self,
        key: &str,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<IssueTimeline> {
        let store = self.ports.reader();
        Ok(self
            .runtime
            .block_on(get_issue_timeline(store.as_ref(), key, actor, agent))?)
    }

    fn get_issue_for_branch(&self, key: &str) -> CliResult<Issue> {
        let store = self.ports.reader();
        Ok(self
            .runtime
            .block_on(get_issue(store.as_ref(), key, Some("human"), None))?)
    }

    fn update_issue(&self, input: UpdateIssueInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(update_issue(self.ports, input))?)
    }

    fn move_issue(&self, input: MoveIssueInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(move_issue(self.ports, input))?)
    }

    fn comment_on_issue(&self, input: CommentInput) -> CliResult<IssueEvent> {
        Ok(self.runtime.block_on(comment_on_issue(self.ports, input))?)
    }

    fn set_issue_labels(&self, input: SetIssueLabelsInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(set_issue_labels(self.ports, input))?)
    }

    fn block_issue(&self, input: BlockIssueInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(block_issue(self.ports, input))?)
    }

    fn unblock_issue(&self, input: UnblockIssueInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(unblock_issue(self.ports, input))?)
    }

    fn add_relation(&self, input: AddRelationInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(add_relation(self.ports, input))?)
    }

    fn remove_relation(&self, input: RemoveRelationInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(remove_relation(self.ports, input))?)
    }

    fn create_feature(&self, input: CreateFeatureInput) -> CliResult<Feature> {
        Ok(self.runtime.block_on(create_feature(self.ports, input))?)
    }

    fn list_features(
        &self,
        input: ListFeaturesInput,
        _actor: Option<&str>,
        _agent: Option<&str>,
    ) -> CliResult<Vec<Feature>> {
        let store = self.ports.reader();
        Ok(self
            .runtime
            .block_on(list_features(store.as_ref(), input))?)
    }

    fn move_feature(&self, input: MoveFeatureInput) -> CliResult<Feature> {
        Ok(self.runtime.block_on(move_feature(self.ports, input))?)
    }

    fn list_ready(
        &self,
        options: &ListReadyOptions,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<ReadyQueue> {
        let store = self.ports.reader();
        Ok(self
            .runtime
            .block_on(list_ready(store.as_ref(), options, actor, agent))?)
    }

    fn claim_next(&self, options: &ClaimNextOptions, agent: &str) -> CliResult<Issue> {
        Ok(self
            .runtime
            .block_on(claim_next(self.ports, options, agent))?)
    }

    fn submit_for_review(&self, input: SubmitForReviewInput) -> CliResult<Issue> {
        Ok(self
            .runtime
            .block_on(submit_for_review(self.ports, input))?)
    }

    fn release_claim(&self, input: ReleaseClaimInput) -> CliResult<Issue> {
        Ok(self.runtime.block_on(release_claim(self.ports, input))?)
    }
}
