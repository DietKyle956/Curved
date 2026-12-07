//! Timeline events: append and read back, with the bigint id decoded as `i64`.
//!
//! Mirrors `src/adapters/postgres/repositories/issue-events.ts`.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use curved_application::ports::{AppendIssueEventInput, IssueEventRepository, PortError};
use curved_domain::{ActorType, EventKind, IssueEvent, Status};
use sqlx::FromRow;

use crate::db::{PgStore, backend, invariant};

const APPEND_SQL: &str =
    "insert into issue_events (issue_id, kind, actor_type, from_status, to_status, body)
     values ($1, $2, $3, $4, $5, $6)
     returning id, issue_id, kind, actor_type, from_status, to_status, body, created_at";

const LIST_SQL: &str =
    "select id, issue_id, kind, actor_type, from_status, to_status, body, created_at
     from issue_events
     where issue_id = $1
     order by id asc";

#[derive(Debug, FromRow)]
struct EventRow {
    id: i64,
    issue_id: i32,
    kind: String,
    actor_type: String,
    from_status: Option<String>,
    to_status: Option<String>,
    body: Option<String>,
    created_at: DateTime<Utc>,
}

impl EventRow {
    fn into_event(self) -> Result<IssueEvent, PortError> {
        Ok(IssueEvent {
            id: self.id,
            issue_id: self.issue_id,
            kind: event_kind(&self.kind)?,
            actor_type: actor_type(&self.actor_type)?,
            from_status: self.from_status.as_deref().map(status).transpose()?,
            to_status: self.to_status.as_deref().map(status).transpose()?,
            body: self.body,
            created_at: self.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        })
    }
}

fn status(raw: &str) -> Result<Status, PortError> {
    Status::parse(raw).ok_or_else(|| invariant(format!("unknown issue status \"{raw}\"")))
}

fn event_kind(raw: &str) -> Result<EventKind, PortError> {
    EventKind::parse(raw).ok_or_else(|| invariant(format!("unknown event kind \"{raw}\"")))
}

fn actor_type(raw: &str) -> Result<ActorType, PortError> {
    ActorType::parse(raw).ok_or_else(|| invariant(format!("unknown actor type \"{raw}\"")))
}

#[async_trait]
impl IssueEventRepository for PgStore {
    async fn append(&self, input: AppendIssueEventInput) -> Result<IssueEvent, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, EventRow>(APPEND_SQL)
                    .bind(input.issue_id)
                    .bind(input.kind.as_str())
                    .bind(input.actor_type.as_str())
                    .bind(input.from_status.map(|status| status.as_str()))
                    .bind(input.to_status.map(|status| status.as_str()))
                    .bind(&input.body),
            )
            .await
            .map_err(backend)?;
        let Some(row) = row else {
            return Err(invariant("issue event insert returned no row"));
        };
        row.into_event()
    }

    async fn list(&self, issue_id: i32) -> Result<Vec<IssueEvent>, PortError> {
        let rows = self
            .fetch_all(sqlx::query_as::<_, EventRow>(LIST_SQL).bind(issue_id))
            .await
            .map_err(backend)?;
        rows.into_iter().map(EventRow::into_event).collect()
    }
}
