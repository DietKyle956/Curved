//! Batch meta load: labels first, then relations, with every requested id
//! seeded so callers never have to guard lookups.
//!
//! Mirrors `src/adapters/postgres/repositories/issue-meta.ts`: at most two
//! statements, unknown ids never queried, both relation lists sorted.

use std::collections::HashMap;

use async_trait::async_trait;
use curved_application::ports::{IssueMetaRepository, PortError};
use curved_domain::{IssueMeta, empty_meta};
use sqlx::FromRow;

use crate::db::{PgStore, backend};

const LOAD_LABELS_SQL: &str = "select il.issue_id, l.name
     from issue_labels il
     join labels l on l.id = il.label_id
     where il.issue_id = any($1::int[])
     order by l.name asc";

const LOAD_RELATIONS_SQL: &str = "select r.blocking_issue_id,
            blocker.key as blocking_key,
            r.blocked_issue_id,
            blocked.key as blocked_key
     from issue_relations r
     join issues blocker on blocker.id = r.blocking_issue_id
     join issues blocked on blocked.id = r.blocked_issue_id
     where r.blocking_issue_id = any($1::int[])
        or r.blocked_issue_id = any($1::int[])";

#[derive(Debug, FromRow)]
struct LabelRow {
    issue_id: i32,
    name: String,
}

#[derive(Debug, FromRow)]
struct RelationRow {
    blocking_issue_id: i32,
    blocking_key: String,
    blocked_issue_id: i32,
    blocked_key: String,
}

#[async_trait]
impl IssueMetaRepository for PgStore {
    async fn load_for_ids(&self, issue_ids: &[i32]) -> Result<HashMap<i32, IssueMeta>, PortError> {
        let mut meta: HashMap<i32, IssueMeta> = HashMap::new();
        if issue_ids.is_empty() {
            return Ok(meta);
        }
        for id in issue_ids {
            meta.insert(*id, empty_meta());
        }

        let labels = self
            .fetch_all(sqlx::query_as::<_, LabelRow>(LOAD_LABELS_SQL).bind(issue_ids))
            .await
            .map_err(backend)?;
        for row in labels {
            if let Some(entry) = meta.get_mut(&row.issue_id) {
                entry.labels.push(row.name);
            }
        }

        let relations = self
            .fetch_all(sqlx::query_as::<_, RelationRow>(LOAD_RELATIONS_SQL).bind(issue_ids))
            .await
            .map_err(backend)?;
        for row in relations {
            if let Some(blocking) = meta.get_mut(&row.blocking_issue_id) {
                blocking.relations.blocks.push(row.blocked_key);
            }
            if let Some(blocked) = meta.get_mut(&row.blocked_issue_id) {
                blocked.relations.blocked_by.push(row.blocking_key);
            }
        }

        for entry in meta.values_mut() {
            entry.relations.blocks.sort();
            entry.relations.blocked_by.sort();
        }
        Ok(meta)
    }
}
