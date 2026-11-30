import type { QueryResultRow } from "pg";
import type { Db } from "../pool.ts";
import type {
  FeatureRecord,
  FeatureRepository,
  LockedFeatureRecord,
} from "../../../application/ports.ts";
import type { FeatureStatus } from "../../../domain/features.ts";

interface FeatureRow extends QueryResultRow {
  id: number;
  project_id: number;
  project_key: string;
  number: number;
  title: string;
  description: string;
  status: FeatureStatus;
  created_at: Date;
  updated_at: Date;
}

interface IdRow extends QueryResultRow {
  id: number;
}

interface LockedFeatureRow extends QueryResultRow {
  id: number;
  status: FeatureStatus;
}

const FEATURE_COLUMNS = `f.id, f.project_id, p.key as project_key, f.number, f.title,
       f.description, f.status, f.created_at, f.updated_at`;

function toRecord(row: FeatureRow): FeatureRecord {
  return {
    id: row.id,
    projectId: row.project_id,
    projectKey: row.project_key,
    number: row.number,
    title: row.title,
    description: row.description,
    status: row.status,
    createdAt: row.created_at,
    updatedAt: row.updated_at,
  };
}

export function createFeatureRepository(db: Db): FeatureRepository {
  return {
    async create(input): Promise<FeatureRecord | null> {
      // The project row lock serializes number allocation per project; the
      // insert then reads max(number) in a fresh statement, so it never uses
      // a snapshot taken before the lock.
      const project = await db.one<IdRow>(
        `select id from projects where key = $1 for update`,
        [input.projectKey],
      );
      if (project === null) {
        return null;
      }

      const created = await db.one<IdRow>(
        `insert into project_features (project_id, number, title, description)
         select p.id,
                coalesce((select max(f2.number) from project_features f2 where f2.project_id = p.id), 0) + 1,
                $2, $3
         from projects p
         where p.id = $1
         returning id`,
        [project.id, input.title, input.description],
      );
      if (created === null) {
        return null;
      }

      const row = await db.one<FeatureRow>(
        `select ${FEATURE_COLUMNS}
         from project_features f
         join projects p on p.id = f.project_id
         where f.id = $1`,
        [created.id],
      );
      if (row === null) {
        throw new Error("created feature could not be read back");
      }
      return toRecord(row);
    },

    async list(input): Promise<FeatureRecord[]> {
      const params: unknown[] = [input.projectKey];
      let statusFilter = "";
      if (input.status !== undefined) {
        params.push(input.status);
        statusFilter = "and f.status = $2";
      }

      const rows = await db.query<FeatureRow>(
        `select ${FEATURE_COLUMNS}
         from project_features f
         join projects p on p.id = f.project_id
         where p.key = $1 ${statusFilter}
         order by f.number asc`,
        params,
      );
      return rows.map(toRecord);
    },

    async lockByNumber(input): Promise<LockedFeatureRecord | null> {
      const row = await db.one<LockedFeatureRow>(
        `select f.id, f.status
         from project_features f
         join projects p on p.id = f.project_id
         where p.key = $1 and f.number = $2
         for update of f`,
        [input.projectKey, input.number],
      );
      return row === null ? null : { id: row.id, status: row.status };
    },

    async updateStatus(input): Promise<FeatureRecord> {
      const row = await db.one<FeatureRow>(
        `update project_features f
         set status = $2, updated_at = now()
         from projects p
         where f.id = $1 and p.id = f.project_id
         returning ${FEATURE_COLUMNS}`,
        [input.id, input.status],
      );
      if (row === null) {
        throw new Error(`feature ${input.id} could not be updated`);
      }
      return toRecord(row);
    },
  };
}
