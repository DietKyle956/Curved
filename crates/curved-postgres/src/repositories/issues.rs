//! Issue rows: the shared projection, the numbering CTE, locking reads, and
//! the ready/claim predicates.
//!
//! Mirrors `src/adapters/postgres/repositories/issues.ts` statement for
//! statement.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use curved_application::ports::{
    ActiveClaim, BlockIssueInput, ClaimCandidate, CreateIssueRecordInput, IssueId, IssueRecord,
    IssueRepository, ListIssuesFilter, ListReadyFilter, LockClaimCandidateInput, LockedIssueRecord,
    PortError, UnblockIssueInput, UpdateIssueFeatureInput, UpdateIssueFieldsInput,
    UpdateIssueParentInput, UpdateIssueSpecInput, UpdateIssueStatusInput,
};
use curved_domain::{FeatureStatus, IssueRef, Priority, Status};
use sqlx::FromRow;

use crate::db::{PgStore, active_claim_conflict, backend, invariant};

/// The projection every issue read selects, byte-identical to `ISSUE_COLUMNS`.
macro_rules! issue_columns {
    () => {
        "i.id, i.project_id, p.key as project_key, i.number, i.key, i.title, i.description,\n       i.status, i.is_spec, i.priority, i.parent_id, pi.key as parent_key, i.blocked_reason, i.claimed_by,\n       f.number as feature_number, f.title as feature_title, f.status as feature_status,\n       i.created_at, i.updated_at"
    };
}

const READBACK_SQL: &str = concat!(
    "select ",
    issue_columns!(),
    "\n       from issues i\n       join projects p on p.id = i.project_id\n       left join issues pi on pi.id = i.parent_id\n       left join project_features f on f.id = i.feature_id\n       where i.id = $1"
);

const FIND_BY_ID_SQL: &str = concat!(
    "select ",
    issue_columns!(),
    "\n     from issues i\n     join projects p on p.id = i.project_id\n     left join issues pi on pi.id = i.parent_id\n     left join project_features f on f.id = i.feature_id\n     where i.id = $1"
);

const FIND_BY_KEY_SQL: &str = concat!(
    "select ",
    issue_columns!(),
    "\n     from issues i\n     join projects p on p.id = i.project_id\n     left join issues pi on pi.id = i.parent_id\n     left join project_features f on f.id = i.feature_id\n     where i.key = $1"
);

const LIST_SQL: &str = concat!(
    "select ",
    issue_columns!(),
    "\n     from issues i\n     join projects p on p.id = i.project_id\n     left join issues pi on pi.id = i.parent_id\n     left join project_features f on f.id = i.feature_id\n     where ($1::text is null or p.key = $1)\n       and ($2::text is null or i.status = $2)\n       and ($3::int is null or f.number = $3)\n     order by p.key asc, i.number asc"
);

const LIST_READY_SQL: &str = concat!(
    "select ",
    issue_columns!(),
    "\n     from issues i\n     join projects p on p.id = i.project_id\n     left join issues pi on pi.id = i.parent_id\n     left join project_features f on f.id = i.feature_id\n     where i.status = 'todo'\n       and not i.is_spec\n       and p.archived_at is null\n       and i.blocked_reason is null\n       and not exists (\n         select 1\n         from issue_relations r\n         join issues blocker on blocker.id = r.blocking_issue_id\n         where r.blocked_issue_id = i.id and blocker.status <> 'done'\n       )\n       and ($1::text is null or p.key = $1)\n     order by i.priority asc, i.number asc, i.key asc"
);

const CREATE_SQL: &str = "with allocated as (
         update projects
         set next_number = next_number + 1
         where key = $1
         returning id, key, next_number - 1 as number
       )
       insert into issues (project_id, number, key, title, description, status, priority, parent_id, is_spec, feature_id)
       select allocated.id,
              allocated.number,
              allocated.key || '-' || allocated.number,
              $2, $3, $4, $5, $6, $7, $8
       from allocated
       returning id";

const LIST_CHILDREN_SQL: &str = "select i.key, i.title, i.status
     from issues i
     where i.parent_id = $1
     order by i.number asc";

const LOCK_BY_KEY_SQL: &str =
    "select i.id, i.key, p.key as project_key, i.status, i.is_spec, i.parent_id, i.claimed_by, i.blocked_reason, i.feature_id
     from issues i
     join projects p on p.id = i.project_id
     where i.key = $1
     for update of i";

const LOCK_PROJECT_HIERARCHY_SQL: &str = "select id from projects where key = $1 for update";

const IS_IN_SUBTREE_SQL: &str = "with recursive subtree as (
       select id from issues where id = $1
       union
       select i.id
       from issues i
       join subtree s on i.parent_id = s.id
     )
     select exists(select 1 from subtree where id = $2) as in_subtree";

const UPDATE_FIELDS_SQL: &str = "update issues i
       set title = coalesce($2, i.title),
           description = coalesce($3, i.description),
           priority = coalesce($4, i.priority),
           updated_at = now()
       where i.key = $1
       returning i.id";

const UPDATE_SPEC_SQL: &str = "update issues set is_spec = $2, updated_at = now() where id = $1";

const UPDATE_FEATURE_SQL: &str =
    "update issues set feature_id = $2, updated_at = now() where id = $1";

const UPDATE_PARENT_SQL: &str =
    "update issues set parent_id = $2, updated_at = now() where id = $1";

const UPDATE_STATUS_SQL: &str =
    "update issues set status = $2, claimed_by = $3, updated_at = now() where id = $1";

const FIND_ACTIVE_CLAIMS_SQL: &str = "select i.key, p.key as project_key
       from issues i
       join projects p on p.id = i.project_id
       where i.claimed_by = $1 and i.status in ('in_progress', 'in_review')
       order by p.key asc, i.number asc";

const LOCK_CLAIM_CANDIDATE_SQL: &str = "select i.id, p.key as project_key
  from issues i
  join projects p on p.id = i.project_id
  where i.status = 'todo'
    and not i.is_spec
    and p.archived_at is null
    and i.blocked_reason is null
    and not exists (
      select 1
      from issue_relations r
      join issues blocker on blocker.id = r.blocking_issue_id
      where r.blocked_issue_id = i.id and blocker.status <> 'done'
    )
    and ($1::text is null or p.key = $1)
    and not exists (
      select 1
      from issues held
      where held.project_id = i.project_id
        and held.claimed_by = $2
        and held.status in ('in_progress', 'in_review')
    )
  order by i.priority asc, i.number asc, i.key asc
  limit 1
  for update of i skip locked";

const BLOCK_SQL: &str = "update issues set status = 'todo', claimed_by = null, blocked_reason = $2, updated_at = now() where id = $1";

const UNBLOCK_SQL: &str =
    "update issues set blocked_reason = null, updated_at = now() where id = $1";

#[derive(Debug, FromRow)]
struct IssueRow {
    id: i32,
    project_id: i32,
    project_key: String,
    number: i32,
    key: String,
    title: String,
    description: String,
    status: String,
    is_spec: bool,
    priority: i32,
    parent_id: Option<i32>,
    parent_key: Option<String>,
    blocked_reason: Option<String>,
    claimed_by: Option<String>,
    feature_number: Option<i32>,
    feature_title: Option<String>,
    feature_status: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl IssueRow {
    fn into_record(self) -> Result<IssueRecord, PortError> {
        Ok(IssueRecord {
            id: self.id,
            project_id: self.project_id,
            project_key: self.project_key,
            number: self.number,
            key: self.key,
            title: self.title,
            description: self.description,
            status: status(&self.status)?,
            is_spec: self.is_spec,
            priority: priority(self.priority)?,
            parent_id: self.parent_id,
            parent_key: self.parent_key,
            blocked_reason: self.blocked_reason,
            claimed_by: self.claimed_by,
            feature_number: self.feature_number,
            feature_title: self.feature_title,
            feature_status: match self.feature_status {
                Some(status) => Some(feature_status(&status)?),
                None => None,
            },
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[derive(Debug, FromRow)]
struct IssueRefRow {
    key: String,
    title: String,
    status: String,
}

#[derive(Debug, FromRow)]
struct LockedIssueRow {
    id: i32,
    key: String,
    project_key: String,
    status: String,
    is_spec: bool,
    parent_id: Option<i32>,
    claimed_by: Option<String>,
    blocked_reason: Option<String>,
    feature_id: Option<i32>,
}

impl LockedIssueRow {
    fn into_record(self) -> Result<LockedIssueRecord, PortError> {
        Ok(LockedIssueRecord {
            id: self.id,
            key: self.key,
            project_key: self.project_key,
            status: status(&self.status)?,
            is_spec: self.is_spec,
            parent_id: self.parent_id,
            claimed_by: self.claimed_by,
            blocked_reason: self.blocked_reason,
            feature_id: self.feature_id,
        })
    }
}

#[derive(Debug, FromRow)]
struct IdRow {
    id: i32,
}

#[derive(Debug, FromRow)]
struct ActiveClaimRow {
    key: String,
    project_key: String,
}

#[derive(Debug, FromRow)]
struct ClaimCandidateRow {
    id: i32,
    project_key: String,
}

#[derive(Debug, FromRow)]
struct ExistsRow {
    in_subtree: bool,
}

fn status(raw: &str) -> Result<Status, PortError> {
    Status::parse(raw).ok_or_else(|| invariant(format!("unknown issue status \"{raw}\"")))
}

fn priority(raw: i32) -> Result<Priority, PortError> {
    u8::try_from(raw)
        .ok()
        .and_then(|value| Priority::try_from(value).ok())
        .ok_or_else(|| invariant(format!("unknown issue priority \"{raw}\"")))
}

fn feature_status(raw: &str) -> Result<FeatureStatus, PortError> {
    FeatureStatus::parse(raw).ok_or_else(|| invariant(format!("unknown feature status \"{raw}\"")))
}

#[async_trait]
impl IssueRepository for PgStore {
    async fn create(
        &self,
        input: CreateIssueRecordInput,
    ) -> Result<Option<IssueRecord>, PortError> {
        let created = self
            .fetch_optional(
                sqlx::query_as::<_, IdRow>(CREATE_SQL)
                    .bind(&input.project_key)
                    .bind(&input.title)
                    .bind(&input.description)
                    .bind(input.status.as_str())
                    .bind(i32::from(input.priority.get()))
                    .bind(input.parent_id)
                    .bind(input.is_spec)
                    .bind(input.feature_id),
            )
            .await
            .map_err(backend)?;
        let Some(created) = created else {
            return Ok(None);
        };

        let row = self
            .fetch_optional(sqlx::query_as::<_, IssueRow>(READBACK_SQL).bind(created.id))
            .await
            .map_err(backend)?;
        let Some(row) = row else {
            return Err(invariant("created issue could not be read back"));
        };
        row.into_record().map(Some)
    }

    async fn find_by_id(&self, id: i32) -> Result<Option<IssueRecord>, PortError> {
        let row = self
            .fetch_optional(sqlx::query_as::<_, IssueRow>(FIND_BY_ID_SQL).bind(id))
            .await
            .map_err(backend)?;
        row.map(IssueRow::into_record).transpose()
    }

    async fn find_by_key(&self, key: &str) -> Result<Option<IssueRecord>, PortError> {
        let row = self
            .fetch_optional(sqlx::query_as::<_, IssueRow>(FIND_BY_KEY_SQL).bind(key))
            .await
            .map_err(backend)?;
        row.map(IssueRow::into_record).transpose()
    }

    async fn list_children(&self, parent_id: i32) -> Result<Vec<IssueRef>, PortError> {
        let rows = self
            .fetch_all(sqlx::query_as::<_, IssueRefRow>(LIST_CHILDREN_SQL).bind(parent_id))
            .await
            .map_err(backend)?;
        rows.into_iter()
            .map(|row| {
                Ok(IssueRef {
                    key: row.key,
                    title: row.title,
                    status: status(&row.status)?,
                })
            })
            .collect()
    }

    async fn lock_project_hierarchy(&self, project_key: &str) -> Result<bool, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, IdRow>(LOCK_PROJECT_HIERARCHY_SQL).bind(project_key),
            )
            .await
            .map_err(backend)?;
        Ok(row.is_some())
    }

    async fn is_in_subtree(&self, ancestor_id: i32, candidate_id: i32) -> Result<bool, PortError> {
        let row = self
            .fetch_one(
                sqlx::query_as::<_, ExistsRow>(IS_IN_SUBTREE_SQL)
                    .bind(ancestor_id)
                    .bind(candidate_id),
            )
            .await
            .map_err(backend)?;
        Ok(row.in_subtree)
    }

    async fn lock_by_key(&self, key: &str) -> Result<Option<LockedIssueRecord>, PortError> {
        let row = self
            .fetch_optional(sqlx::query_as::<_, LockedIssueRow>(LOCK_BY_KEY_SQL).bind(key))
            .await
            .map_err(backend)?;
        row.map(LockedIssueRow::into_record).transpose()
    }

    async fn list(&self, filter: ListIssuesFilter) -> Result<Vec<IssueRecord>, PortError> {
        let rows = self
            .fetch_all(
                sqlx::query_as::<_, IssueRow>(LIST_SQL)
                    .bind(filter.project.as_deref())
                    .bind(filter.status.map(|status| status.as_str()))
                    .bind(filter.feature),
            )
            .await
            .map_err(backend)?;
        rows.into_iter().map(IssueRow::into_record).collect()
    }

    async fn update_fields(
        &self,
        input: UpdateIssueFieldsInput,
    ) -> Result<Option<IssueId>, PortError> {
        let updated = self
            .fetch_optional(
                sqlx::query_as::<_, IdRow>(UPDATE_FIELDS_SQL)
                    .bind(&input.key)
                    .bind(&input.title)
                    .bind(&input.description)
                    .bind(input.priority.map(|priority| i32::from(priority.get()))),
            )
            .await
            .map_err(backend)?;
        Ok(updated.map(|row| IssueId { id: row.id }))
    }

    async fn update_spec(&self, input: UpdateIssueSpecInput) -> Result<(), PortError> {
        self.execute(
            sqlx::query(UPDATE_SPEC_SQL)
                .bind(input.id)
                .bind(input.is_spec),
        )
        .await
        .map_err(backend)?;
        Ok(())
    }

    async fn update_feature(&self, input: UpdateIssueFeatureInput) -> Result<(), PortError> {
        self.execute(
            sqlx::query(UPDATE_FEATURE_SQL)
                .bind(input.id)
                .bind(input.feature_id),
        )
        .await
        .map_err(backend)?;
        Ok(())
    }

    async fn update_parent(&self, input: UpdateIssueParentInput) -> Result<(), PortError> {
        self.execute(
            sqlx::query(UPDATE_PARENT_SQL)
                .bind(input.id)
                .bind(input.parent_id),
        )
        .await
        .map_err(backend)?;
        Ok(())
    }

    async fn update_status(&self, input: UpdateIssueStatusInput) -> Result<(), PortError> {
        self.execute(
            sqlx::query(UPDATE_STATUS_SQL)
                .bind(input.id)
                .bind(input.status.as_str())
                .bind(&input.claimed_by),
        )
        .await
        .map_err(active_claim_conflict)?;
        Ok(())
    }

    async fn find_active_claims(&self, agent: &str) -> Result<Vec<ActiveClaim>, PortError> {
        let rows = self
            .fetch_all(sqlx::query_as::<_, ActiveClaimRow>(FIND_ACTIVE_CLAIMS_SQL).bind(agent))
            .await
            .map_err(backend)?;
        Ok(rows
            .into_iter()
            .map(|row| ActiveClaim {
                key: row.key,
                project_key: row.project_key,
            })
            .collect())
    }

    async fn list_ready(&self, filter: ListReadyFilter) -> Result<Vec<IssueRecord>, PortError> {
        let rows = self
            .fetch_all(
                sqlx::query_as::<_, IssueRow>(LIST_READY_SQL).bind(filter.project.as_deref()),
            )
            .await
            .map_err(backend)?;
        rows.into_iter().map(IssueRow::into_record).collect()
    }

    async fn lock_claim_candidate(
        &self,
        input: LockClaimCandidateInput,
    ) -> Result<Option<ClaimCandidate>, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, ClaimCandidateRow>(LOCK_CLAIM_CANDIDATE_SQL)
                    .bind(input.project.as_deref())
                    .bind(&input.agent),
            )
            .await
            .map_err(backend)?;
        Ok(row.map(|row| ClaimCandidate {
            id: row.id,
            project_key: row.project_key,
        }))
    }

    async fn block(&self, input: BlockIssueInput) -> Result<(), PortError> {
        self.execute(sqlx::query(BLOCK_SQL).bind(input.id).bind(&input.reason))
            .await
            .map_err(backend)?;
        Ok(())
    }

    async fn unblock(&self, input: UnblockIssueInput) -> Result<(), PortError> {
        self.execute(sqlx::query(UNBLOCK_SQL).bind(input.id))
            .await
            .map_err(backend)?;
        Ok(())
    }
}
