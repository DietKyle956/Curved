//! The `CURVED_API_URL` CLI backend.
//!
//! Commands keep their local parsing, validation order, and output format;
//! this module translates their inputs into the existing HTTP API calls,
//! selects the bearer token that matches the requested actor, and unwraps the
//! JSON envelopes back into the same domain types the local backend returns.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use reqwest::{Client, Method, StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::runtime::Runtime;

use curved_application::AppError;
use curved_application::use_cases::blocking::{BlockIssueInput, UnblockIssueInput};
use curved_application::use_cases::comments::CommentInput;
use curved_application::use_cases::features::{
    CreateFeatureInput, ListFeaturesInput, MoveFeatureInput,
};
use curved_application::use_cases::issues::{
    CreateIssueInput, IssueTimeline, ListIssuesOptions, MoveIssueInput, UpdateIssueInput,
};
use curved_application::use_cases::labels::SetIssueLabelsInput;
use curved_application::use_cases::projects::{
    CreateProjectInput, DeleteProjectInput, DeletedProject, ListProjectsOptions, UpdateProjectInput,
};
use curved_application::use_cases::queue::{
    ClaimNextOptions, ListReadyOptions, ReadyQueue, ReleaseClaimInput, SubmitForReviewInput,
};
use curved_application::use_cases::relations::{AddRelationInput, RemoveRelationInput};
use curved_domain::{
    ActorType, CreatedAgent, Feature, Issue, IssueEvent, IssueRef, ProjectWithProgress,
    ResolvedContext, js_trim, resolve_context,
};

use crate::backend::CliBackend;
use crate::deps::require_agent_token_value;
use crate::error::{CliError, CliResult};

/// The HTTP-backed implementation of [`CliBackend`].
pub struct RemoteBackend<'a> {
    base_url: String,
    ui_token: String,
    agent_token: String,
    runtime: &'a Runtime,
    client: Result<Client, String>,
    identities: RefCell<HashMap<String, ActorInfo>>,
}

impl<'a> RemoteBackend<'a> {
    pub fn new(
        base_url: String,
        ui_token: String,
        agent_token: String,
        runtime: &'a Runtime,
    ) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| error.to_string());
        Self {
            base_url,
            ui_token,
            agent_token,
            runtime,
            client,
            identities: RefCell::new(HashMap::new()),
        }
    }

    fn client(&self) -> CliResult<&Client> {
        match &self.client {
            Ok(client) => Ok(client),
            Err(error) => Err(CliError::Other(format!(
                "curved: could not initialize the HTTP client: {error}"
            ))),
        }
    }

    fn build_url(&self, segments: &[&str], query: &[(&str, &str)]) -> CliResult<Url> {
        let raw = js_trim(&self.base_url);
        let mut url = Url::parse(raw).map_err(|error| {
            CliError::Other(format!(
                "curved: CURVED_API_URL is not a valid URL: {error}"
            ))
        })?;
        if url.scheme() != "http" && url.scheme() != "https" {
            return Err(CliError::Other(
                "curved: CURVED_API_URL must use http or https".to_owned(),
            ));
        }
        if url.host_str().is_none() {
            return Err(CliError::Other(
                "curved: CURVED_API_URL must include a host".to_owned(),
            ));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(CliError::Other(
                "curved: CURVED_API_URL must not include a query or fragment".to_owned(),
            ));
        }
        let path = url.path().trim_end_matches('/');
        let base_path = if path.ends_with("/api") {
            path.to_owned()
        } else if path.is_empty() {
            "/api".to_owned()
        } else {
            format!("{path}/api")
        };
        url.set_path(&base_path);
        {
            let mut path_segments = url.path_segments_mut().map_err(|_| {
                CliError::Other("curved: CURVED_API_URL cannot be used as a base".to_owned())
            })?;
            for segment in segments {
                path_segments.push(segment);
            }
        }
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
        }
        Ok(url)
    }

    async fn send(
        &self,
        method: Method,
        segments: &[&str],
        query: &[(&str, &str)],
        bearer: &str,
        body: Option<&Value>,
    ) -> CliResult<Option<String>> {
        let url = self.build_url(segments, query)?;
        let client = self.client()?;
        let auth = format!("Bearer {bearer}");
        let auth_value =
            reqwest::header::HeaderValue::from_str(&auth).map_err(|_| CliError::Service {
                code: "not_authenticated".to_owned(),
                message:
                    "the bearer token contains characters that cannot be sent in an HTTP header"
                        .to_owned(),
            })?;
        let mut request = client
            .request(method, url)
            .header(reqwest::header::AUTHORIZATION, auth_value);
        if let Some(body) = body {
            let bytes = serde_json::to_vec(body).map_err(|error| {
                CliError::Other(format!("curved: could not encode request: {error}"))
            })?;
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes);
        }
        let response = request
            .send()
            .await
            .map_err(|error| CliError::Other(format!("curved: API request failed: {error}")))?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            CliError::Other(format!("curved: could not read the API response: {error}"))
        })?;
        if !status.is_success() {
            return Err(api_error(status, &text));
        }
        if text.trim().is_empty() {
            Ok(None)
        } else {
            Ok(Some(text))
        }
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        segments: &[&str],
        query: &[(&str, &str)],
        bearer: &str,
        body: Option<&Value>,
    ) -> CliResult<T> {
        let text = self
            .send(method, segments, query, bearer, body)
            .await?
            .ok_or_else(|| {
                CliError::Other("curved: the API returned an empty response".to_owned())
            })?;
        serde_json::from_str(&text)
            .map_err(|error| CliError::Other(format!("curved: invalid JSON from the API: {error}")))
    }

    fn me(&self, token: &str) -> CliResult<ActorInfo> {
        if let Some(actor) = self.identities.borrow().get(token).cloned() {
            return Ok(actor);
        }
        let actor = self.runtime.block_on(async {
            let envelope: MeEnvelope = self
                .send_json(Method::GET, &["me"], &[], token, None)
                .await?;
            Ok::<_, CliError>(envelope.actor)
        })?;
        self.identities
            .borrow_mut()
            .insert(token.to_owned(), actor.clone());
        Ok(actor)
    }

    fn ui_bearer(&self) -> CliResult<String> {
        let token = js_trim(&self.ui_token);
        if token.is_empty() {
            return Err(CliError::Service {
                code: "not_authenticated".to_owned(),
                message:
                    "no UI token: set CURVED_UI_TOKEN to use human commands with CURVED_API_URL"
                        .to_owned(),
            });
        }
        Ok(token.to_owned())
    }

    fn agent_bearer(&self) -> CliResult<String> {
        let token = require_agent_token_value(&self.agent_token)?;
        Ok(token.to_owned())
    }

    fn identity(&self, actor: Option<&str>, agent: Option<&str>) -> CliResult<RemoteIdentity> {
        let context = resolve_context(actor, agent)
            .map_err(|error| CliError::from(AppError::Service(error)))?;
        let bearer = match context.actor {
            ActorType::Human => {
                let token = self.ui_bearer()?;
                let me = self.me(&token)?;
                if me.kind != "human" {
                    return Err(CliError::Service {
                        code: "not_authenticated".to_owned(),
                        message: format!(
                            "CURVED_UI_TOKEN authenticates as {}, not human",
                            actor_label(&me)
                        ),
                    });
                }
                token
            }
            ActorType::Agent => self.agent_identity(context.agent.as_deref())?,
            other => {
                return Err(CliError::Service {
                    code: "not_authenticated".to_owned(),
                    message: format!(
                        "remote mode cannot authenticate as actor \"{}\"; the HTTP API accepts only human and agent bearers",
                        other.as_str()
                    ),
                });
            }
        };
        Ok(RemoteIdentity { bearer, context })
    }

    fn agent_identity(&self, expected: Option<&str>) -> CliResult<String> {
        let token = self.agent_bearer()?;
        let me = self.me(&token)?;
        if me.kind != "agent" {
            return Err(CliError::Service {
                code: "not_authenticated".to_owned(),
                message: "agent token is not valid".to_owned(),
            });
        }
        let actual = me.name.unwrap_or_default();
        if let Some(expected) = expected.map(js_trim).filter(|value| !value.is_empty())
            && actual != expected
        {
            return Err(CliError::Service {
                code: "not_authenticated".to_owned(),
                message: format!(
                    "CURVED_AGENT_TOKEN authenticates as \"{actual}\", not agent \"{expected}\""
                ),
            });
        }
        Ok(token)
    }
}

struct RemoteIdentity {
    bearer: String,
    context: ResolvedContext,
}

fn actor_label(actor: &ActorInfo) -> String {
    match &actor.name {
        Some(name) => format!("{} \"{name}\"", actor.kind),
        None => actor.kind.clone(),
    }
}

fn api_error(status: StatusCode, body: &str) -> CliError {
    #[derive(Deserialize)]
    struct ErrorEnvelope {
        error: ErrorDetail,
    }
    #[derive(Deserialize)]
    struct ErrorDetail {
        code: String,
        message: String,
    }
    if let Ok(envelope) = serde_json::from_str::<ErrorEnvelope>(body) {
        return CliError::Service {
            code: envelope.error.code,
            message: envelope.error.message,
        };
    }
    let detail = body.trim();
    if detail.is_empty() {
        CliError::Other(format!(
            "curved: API request failed with HTTP {}",
            status.as_u16()
        ))
    } else {
        CliError::Other(format!(
            "curved: API request failed with HTTP {}: {detail}",
            status.as_u16()
        ))
    }
}

fn insert_opt<T: Into<Value>>(map: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(value) = value {
        map.insert(key.to_owned(), value.into());
    }
}

fn insert_nullable<T: Into<Value>>(
    map: &mut Map<String, Value>,
    key: &str,
    value: Option<Option<T>>,
) {
    match value {
        None => {}
        Some(None) => {
            map.insert(key.to_owned(), Value::Null);
        }
        Some(Some(value)) => {
            map.insert(key.to_owned(), value.into());
        }
    }
}

fn body_object(map: Map<String, Value>) -> Value {
    Value::Object(map)
}

#[derive(Clone, Deserialize)]
struct ActorInfo {
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
}

#[derive(Deserialize)]
struct MeEnvelope {
    actor: ActorInfo,
}

#[derive(Deserialize)]
struct ProjectEnvelope {
    project: ProjectWithProgress,
}

#[derive(Deserialize)]
struct ProjectsEnvelope {
    projects: Vec<ProjectWithProgress>,
}

#[derive(Deserialize)]
struct IssueEnvelope {
    issue: Issue,
}

#[derive(Deserialize)]
struct IssuesEnvelope {
    issues: Vec<Issue>,
}

#[derive(Deserialize)]
struct TimelineEnvelope {
    issue: Issue,
    events: Vec<IssueEvent>,
    children: Vec<IssueRef>,
}

#[derive(Deserialize)]
struct EventEnvelope {
    event: IssueEvent,
}

#[derive(Deserialize)]
struct FeatureEnvelope {
    feature: Feature,
}

#[derive(Deserialize)]
struct FeaturesEnvelope {
    features: Vec<Feature>,
}

#[derive(Deserialize)]
struct ReadyEnvelope {
    ready: Vec<Issue>,
    busy: Vec<String>,
}

impl CliBackend for RemoteBackend<'_> {
    fn authenticate_agent(&self) -> CliResult<String> {
        let token = self.agent_identity(None)?;
        let me = self.me(&token)?;
        Ok(me.name.unwrap_or_default())
    }

    fn create_agent(&self, _name: &str) -> CliResult<CreatedAgent> {
        Err(CliError::Other(
            "remote mode: agent add is local-only; unset CURVED_API_URL and run it against the database"
                .to_owned(),
        ))
    }

    fn create_project(&self, input: CreateProjectInput) -> CliResult<ProjectWithProgress> {
        let bearer = self.ui_bearer()?;
        let mut map = Map::new();
        map.insert("key".to_owned(), Value::String(input.key));
        map.insert("name".to_owned(), Value::String(input.name));
        insert_opt(&mut map, "summary", input.summary);
        insert_opt(&mut map, "description", input.description);
        insert_opt(&mut map, "status", input.status);
        insert_opt(&mut map, "priority", input.priority);
        insert_opt(&mut map, "startDate", input.start_date);
        insert_opt(&mut map, "targetDate", input.target_date);
        let body = body_object(map);
        let envelope: ProjectEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["projects"],
            &[],
            &bearer,
            Some(&body),
        ))?;
        Ok(envelope.project)
    }

    fn list_projects(
        &self,
        options: Option<ListProjectsOptions>,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<Vec<ProjectWithProgress>> {
        let identity = self.identity(actor, agent)?;
        let query = if options.is_some_and(|options| options.include_archived) {
            vec![("includeArchived", "true")]
        } else {
            Vec::new()
        };
        let envelope: ProjectsEnvelope = self.runtime.block_on(self.send_json(
            Method::GET,
            &["projects"],
            &query,
            &identity.bearer,
            None,
        ))?;
        Ok(envelope.projects)
    }

    fn get_project(
        &self,
        key: &str,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<ProjectWithProgress> {
        let identity = self.identity(actor, agent)?;
        let envelope: ProjectEnvelope = self.runtime.block_on(self.send_json(
            Method::GET,
            &["projects", key],
            &[],
            &identity.bearer,
            None,
        ))?;
        Ok(envelope.project)
    }

    fn update_project(&self, input: UpdateProjectInput) -> CliResult<ProjectWithProgress> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        let mut map = Map::new();
        insert_opt(&mut map, "name", input.name);
        insert_opt(&mut map, "summary", input.summary);
        insert_opt(&mut map, "description", input.description);
        insert_opt(&mut map, "status", input.status);
        insert_nullable(&mut map, "priority", input.priority);
        insert_nullable(&mut map, "startDate", input.start_date);
        insert_nullable(&mut map, "targetDate", input.target_date);
        insert_opt(&mut map, "archived", input.archived);
        let body = body_object(map);
        let envelope: ProjectEnvelope = self.runtime.block_on(self.send_json(
            Method::PATCH,
            &["projects", &input.key],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.project)
    }

    fn delete_project(&self, input: DeleteProjectInput) -> CliResult<DeletedProject> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        let body = json!({ "confirmKey": input.confirm_key });
        self.runtime.block_on(self.send(
            Method::DELETE,
            &["projects", &input.key],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(DeletedProject { key: input.key })
    }

    fn create_issue(&self, input: CreateIssueInput) -> CliResult<Issue> {
        let identity = self.identity(input.actor.as_deref(), None)?;
        let mut map = Map::new();
        map.insert("project".to_owned(), Value::String(input.project));
        map.insert("title".to_owned(), Value::String(input.title));
        insert_opt(&mut map, "description", input.description);
        insert_opt(&mut map, "priority", input.priority);
        insert_opt(&mut map, "status", input.status);
        insert_opt(&mut map, "parent", input.parent);
        if input.spec {
            map.insert("spec".to_owned(), Value::Bool(true));
        }
        insert_opt(&mut map, "feature", input.feature);
        let body = body_object(map);
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues"],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn list_issues(
        &self,
        options: Option<ListIssuesOptions>,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<Vec<Issue>> {
        let identity = self.identity(actor, agent)?;
        let mut query = Vec::new();
        if let Some(options) = &options {
            if let Some(project) = options.project.as_deref() {
                query.push(("project", project));
            }
            if let Some(status) = options.status.as_deref() {
                query.push(("status", status));
            }
            if let Some(feature) = options.feature.as_deref() {
                query.push(("feature", feature));
            }
        }
        let envelope: IssuesEnvelope = self.runtime.block_on(self.send_json(
            Method::GET,
            &["issues"],
            &query,
            &identity.bearer,
            None,
        ))?;
        Ok(envelope.issues)
    }

    fn get_issue_timeline(
        &self,
        key: &str,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<IssueTimeline> {
        let identity = self.identity(actor, agent)?;
        let envelope: TimelineEnvelope = self.runtime.block_on(self.send_json(
            Method::GET,
            &["issues", key],
            &[],
            &identity.bearer,
            None,
        ))?;
        Ok(IssueTimeline {
            issue: envelope.issue,
            events: envelope.events,
            children: envelope.children,
        })
    }

    fn get_issue_for_branch(&self, key: &str) -> CliResult<Issue> {
        let bearer = if js_trim(&self.ui_token).is_empty() {
            self.agent_bearer()?
        } else {
            self.ui_bearer()?
        };
        let envelope: TimelineEnvelope = self.runtime.block_on(self.send_json(
            Method::GET,
            &["issues", key],
            &[],
            &bearer,
            None,
        ))?;
        Ok(envelope.issue)
    }

    fn update_issue(&self, input: UpdateIssueInput) -> CliResult<Issue> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        let mut map = Map::new();
        insert_opt(&mut map, "title", input.title);
        insert_opt(&mut map, "description", input.description);
        insert_opt(&mut map, "priority", input.priority);
        insert_opt(&mut map, "spec", input.spec);
        insert_nullable(&mut map, "feature", input.feature);
        insert_nullable(&mut map, "parent", input.parent);
        let body = body_object(map);
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::PATCH,
            &["issues", &input.key],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn move_issue(&self, input: MoveIssueInput) -> CliResult<Issue> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        if identity.context.actor == ActorType::Agent && identity.context.agent.is_none() {
            return Err(CliError::Service {
                code: "validation".to_owned(),
                message: "actor \"agent\" requires an agent identity".to_owned(),
            });
        }
        let mut map = Map::new();
        map.insert("to".to_owned(), Value::String(input.to));
        insert_opt(&mut map, "body", input.body);
        let body = body_object(map);
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.key, "transition"],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn comment_on_issue(&self, input: CommentInput) -> CliResult<IssueEvent> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        if identity.context.actor == ActorType::Agent && identity.context.agent.is_none() {
            return Err(CliError::Service {
                code: "validation".to_owned(),
                message: "actor \"agent\" requires an agent identity".to_owned(),
            });
        }
        let body = json!({ "body": input.body });
        let envelope: EventEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.key, "comments"],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.event)
    }

    fn set_issue_labels(&self, input: SetIssueLabelsInput) -> CliResult<Issue> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        let labels = input
            .labels
            .into_iter()
            .map(Value::String)
            .collect::<Vec<_>>();
        let body = json!({ "labels": labels });
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.key, "labels"],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn block_issue(&self, input: BlockIssueInput) -> CliResult<Issue> {
        let bearer = self.agent_identity(Some(&input.agent))?;
        let body = json!({ "reason": input.reason });
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.key, "block"],
            &[],
            &bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn unblock_issue(&self, input: UnblockIssueInput) -> CliResult<Issue> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        let body = json!({});
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.key, "unblock"],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn add_relation(&self, input: AddRelationInput) -> CliResult<Issue> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        if identity.context.actor == ActorType::Agent && identity.context.agent.is_none() {
            return Err(CliError::Service {
                code: "validation".to_owned(),
                message: "actor \"agent\" requires an agent identity; use --as-agent or pass --agent <name>"
                    .to_owned(),
            });
        }
        let body = json!({ "blocking": input.blocking });
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.blocked, "relations"],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn remove_relation(&self, input: RemoveRelationInput) -> CliResult<Issue> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        if identity.context.actor == ActorType::Agent && identity.context.agent.is_none() {
            return Err(CliError::Service {
                code: "validation".to_owned(),
                message: "actor \"agent\" requires an agent identity; use --as-agent or pass --agent <name>"
                    .to_owned(),
            });
        }
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::DELETE,
            &["issues", &input.blocked, "relations", &input.blocking],
            &[],
            &identity.bearer,
            None,
        ))?;
        Ok(envelope.issue)
    }

    fn create_feature(&self, input: CreateFeatureInput) -> CliResult<Feature> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        let mut map = Map::new();
        map.insert("title".to_owned(), Value::String(input.title));
        insert_opt(&mut map, "description", input.description);
        let body = body_object(map);
        let envelope: FeatureEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["projects", &input.project, "features"],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.feature)
    }

    fn list_features(
        &self,
        input: ListFeaturesInput,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<Vec<Feature>> {
        let identity = self.identity(actor, agent)?;
        let query = match input.status.as_deref() {
            Some(status) => vec![("status", status)],
            None => Vec::new(),
        };
        let envelope: FeaturesEnvelope = self.runtime.block_on(self.send_json(
            Method::GET,
            &["projects", &input.project, "features"],
            &query,
            &identity.bearer,
            None,
        ))?;
        Ok(envelope.features)
    }

    fn move_feature(&self, input: MoveFeatureInput) -> CliResult<Feature> {
        let identity = self.identity(input.actor.as_deref(), input.agent.as_deref())?;
        let body = json!({ "status": input.status });
        let number = input.number.to_string();
        let envelope: FeatureEnvelope = self.runtime.block_on(self.send_json(
            Method::PATCH,
            &["projects", &input.project, "features", &number],
            &[],
            &identity.bearer,
            Some(&body),
        ))?;
        Ok(envelope.feature)
    }

    fn list_ready(
        &self,
        options: &ListReadyOptions,
        actor: Option<&str>,
        agent: Option<&str>,
    ) -> CliResult<ReadyQueue> {
        let identity = self.identity(actor, agent)?;
        let query = match options.project.as_deref() {
            Some(project) => vec![("project", project)],
            None => Vec::new(),
        };
        let envelope: ReadyEnvelope = self.runtime.block_on(self.send_json(
            Method::GET,
            &["ready"],
            &query,
            &identity.bearer,
            None,
        ))?;
        Ok(ReadyQueue {
            ready: envelope.ready,
            busy: envelope.busy,
        })
    }

    fn claim_next(&self, options: &ClaimNextOptions, agent: &str) -> CliResult<Issue> {
        let bearer = self.agent_identity(Some(agent))?;
        let query = match options.project.as_deref() {
            Some(project) => vec![("project", project)],
            None => Vec::new(),
        };
        let body = json!({});
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["claims", "next"],
            &query,
            &bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn submit_for_review(&self, input: SubmitForReviewInput) -> CliResult<Issue> {
        let bearer = self.agent_identity(Some(&input.agent))?;
        let body = json!({ "summary": input.summary });
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.key, "review"],
            &[],
            &bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }

    fn release_claim(&self, input: ReleaseClaimInput) -> CliResult<Issue> {
        let bearer = self.agent_identity(Some(&input.agent))?;
        let body = json!({});
        let envelope: IssueEnvelope = self.runtime.block_on(self.send_json(
            Method::POST,
            &["issues", &input.key, "release"],
            &[],
            &bearer,
            Some(&body),
        ))?;
        Ok(envelope.issue)
    }
}
