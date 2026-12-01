import type { QueryResultRow } from "pg";
import type { Db } from "../pool.ts";
import { pgErrorConstraint } from "../pool.ts";
import type {
  IssueRecord,
  IssueRepository,
  LockedIssueRecord,
} from "../../../application/ports.ts";
import { ActiveClaimConflict } from "../../../application/ports.ts";
import type { Priority, Status } from "../../../domain/status.ts";
import type { IssueRef } from "../../../domain/types.ts";

interface IssueRow extends QueryResultRow {
  id: number;
  project_id: number;
  project_key: string;
  number: number;
  key: string;
  title: string;
  description: string;
  status: Status;
  is_spec: boolean;
  priority: Priority;
  parent_id: number | null;
  parent_key: string | null;
  blocked_reason: string | null;
  claimed_by: string | null;
  created_at: Date;
  updated_at: Date;
}

interface IssueRefRow extends QueryResultRow {
  key: string;
  title: string;
  status: Status;
}


interface LockedIssueRow extends QueryResultRow {
  id: number;
  key: string;
  project_key: string;
  status: Status;
  is_spec: boolean;
  claimed_by: string | null;
  blocked_reason: string | null;
}

interface IdRow extends QueryResultRow {
  id: number;
}

interface ActiveClaimRow extends QueryResultRow {
  key: string;
  project_key: string;
}

interface ClaimCandidateRow extends QueryResultRow {
  id: number;
  project_key: string;
}

const ISSUE_COLUMNS = `i.id, i.project_id, p.key as project_key, i.number, i.key, i.title, i.description,
       i.status, i.is_spec, i.priority, i.parent_id, pi.key as parent_key, i.blocked_reason, i.claimed_by,
       i.created_at, i.updated_at`;

function toRecord(row: IssueRow): IssueRecord {
  return {
    id: row.id,
    projectId: row.project_id,
    projectKey: row.project_key,
    number: row.number,
    key: row.key,
    title: row.title,
    description: row.description,
    status: row.status,
    isSpec: row.is_spec,
    priority: row.priority,
    parentId: row.parent_id,
    parentKey: row.parent_key,
    blockedReason: row.blocked_reason,
    claimedBy: row.claimed_by,
    createdAt: row.created_at,
    updatedAt: row.updated_at,
  };
}

function toLockedRecord(row: LockedIssueRow): LockedIssueRecord {
  return {
    id: row.id,
    key: row.key,
    projectKey: row.project_key,
    status: row.status,
    isSpec: row.is_spec,
    claimedBy: row.claimed_by,
    blockedReason: row.blocked_reason,
  };
}

export function createIssueRepository(db: Db): IssueRepository {
  return {
    async create(input): Promise<IssueRecord | null> {
      const created = await db.one<IdRow>(
        `with allocated as (
         update projects
         set next_number = next_number + 1
         where key = $1
         returning id, key, next_number - 1 as number
       )
       insert into issues (project_id, number, key, title, description, status, priority, parent_id, is_spec)
       select allocated.id,
              allocated.number,
              allocated.key || '-' || allocated.number,
              $2, $3, $4, $5, $6, $7
       from allocated
       returning id`,
        [
          input.projectKey,
          input.title,
          input.description,
          input.status,
          input.priority,
          input.parentId,
          input.isSpec,
        ],
      );
      if (created === null) {
        return null;
      }

      const row = await db.one<IssueRow>(
        `select ${ISSUE_COLUMNS}
       from issues i
       join projects p on p.id = i.project_id
       left join issues pi on pi.id = i.parent_id
       where i.id = $1`,
        [created.id],
      );
      if (row === null) {
        throw new Error("created issue could not be read back");
      }
      return toRecord(row);
    },

    async findById(id: number): Promise<IssueRecord | null> {
      const row = await db.one<IssueRow>(
        `select ${ISSUE_COLUMNS}
     from issues i
     join projects p on p.id = i.project_id
     left join issues pi on pi.id = i.parent_id
     where i.id = $1`,
        [id],
      );
      return row === null ? null : toRecord(row);
    },

    async findByKey(key: string): Promise<IssueRecord | null> {
      const row = await db.one<IssueRow>(
        `select ${ISSUE_COLUMNS}
     from issues i
     join projects p on p.id = i.project_id
     left join issues pi on pi.id = i.parent_id
     where i.key = $1`,
        [key],
      );
      return row === null ? null : toRecord(row);
    },

    async listChildren(parentId: number): Promise<IssueRef[]> {
      const rows = await db.query<IssueRefRow>(
        `select i.key, i.title, i.status
     from issues i
     where i.parent_id = $1
     order by i.number asc`,
        [parentId],
      );
      return rows.map((row) => ({ key: row.key, title: row.title, status: row.status }));
    },

    async lockByKey(key: string): Promise<LockedIssueRecord | null> {
      const row = await db.one<LockedIssueRow>(
        `select i.id, i.key, p.key as project_key, i.status, i.is_spec, i.claimed_by, i.blocked_reason
     from issues i
     join projects p on p.id = i.project_id
     where i.key = $1
     for update of i`,
        [key],
      );
      return row === null ? null : toLockedRecord(row);
    },

    async list(filter): Promise<IssueRecord[]> {
      const rows = await db.query<IssueRow>(
        `select ${ISSUE_COLUMNS}
     from issues i
     join projects p on p.id = i.project_id
     left join issues pi on pi.id = i.parent_id
     where ($1::text is null or p.key = $1)
       and ($2::text is null or i.status = $2)
     order by p.key asc, i.number asc`,
        [filter.project, filter.status],
      );
      return rows.map(toRecord);
    },

    async updateFields(input): Promise<{ id: number } | null> {
      const updated = await db.one<IdRow>(
        `update issues i
       set title = coalesce($2, i.title),
           description = coalesce($3, i.description),
           priority = coalesce($4, i.priority),
           updated_at = now()
       where i.key = $1
       returning i.id`,
        [input.key, input.title, input.description, input.priority],
      );
      return updated === null ? null : { id: updated.id };
    },

    async updateSpec(input): Promise<void> {
      await db.query(
        `update issues set is_spec = $2, updated_at = now() where id = $1`,
        [input.id, input.isSpec],
      );
    },

    async updateStatus(input): Promise<void> {
      try {
        await db.query(
          `update issues set status = $2, claimed_by = $3, updated_at = now() where id = $1`,
          [input.id, input.status, input.claimedBy],
        );
      } catch (error) {
        if (pgErrorConstraint(error) === "issues_one_active_claim_per_agent_project") {
          throw new ActiveClaimConflict();
        }
        throw error;
      }
    },

    async findActiveClaims(agent: string): Promise<{ key: string; projectKey: string }[]> {
      const rows = await db.query<ActiveClaimRow>(
        `select i.key, p.key as project_key
       from issues i
       join projects p on p.id = i.project_id
       where i.claimed_by = $1 and i.status in ('in_progress', 'in_review')
       order by p.key asc, i.number asc`,
        [agent],
      );
      return rows.map((row) => ({ key: row.key, projectKey: row.project_key }));
    },

    async listReady(filter): Promise<IssueRecord[]> {
      const rows = await db.query<IssueRow>(
        `select ${ISSUE_COLUMNS}
     from issues i
     join projects p on p.id = i.project_id
     left join issues pi on pi.id = i.parent_id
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
     order by i.priority asc, i.number asc, i.key asc`,
        [filter.project],
      );
      return rows.map(toRecord);
    },

    async lockClaimCandidate(input): Promise<{ id: number; projectKey: string } | null> {
      const row = await db.one<ClaimCandidateRow>(
        `select i.id, p.key as project_key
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
  for update of i skip locked`,
        [input.project, input.agent],
      );
      return row === null ? null : { id: row.id, projectKey: row.project_key };
    },

    async block(input): Promise<void> {
      await db.query(
        `update issues set status = 'todo', claimed_by = null, blocked_reason = $2, updated_at = now() where id = $1`,
        [input.id, input.reason],
      );
    },

    async unblock(input): Promise<void> {
      await db.query(
        `update issues set blocked_reason = null, updated_at = now() where id = $1`,
        [input.id],
      );
    },
  };
}
