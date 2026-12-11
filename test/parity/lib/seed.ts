import { createHash } from "node:crypto";

import { Client } from "pg";

import type { ParityDatabase } from "./db.ts";

/**
 * Deterministic database seeding for the parity suites, now that the Node
 * application layer is retired. Every helper writes exactly the rows the
 * corresponding application use case wrote, including the `issue_events`
 * rows the frozen goldens observe, so only public wire behavior is under test.
 */

/** Opens a dedicated client, runs `fn`, and always closes it. */
export async function withSeed<T>(
  database: ParityDatabase,
  fn: (client: Client) => Promise<T>,
): Promise<T> {
  const client = new Client({ connectionString: database.url });
  await client.connect();
  try {
    return await fn(client);
  } finally {
    await client.end();
  }
}

/**
 * A stable agent token for a parity seed. The real codec mints 24 random bytes
 * as `crv_` plus 32 base64url characters; the shape is all that matters here
 * because only its SHA-256 hash is stored and the golden normalizes tokens.
 */
export function parityAgentToken(name: string): string {
  const body = createHash("sha256")
    .update(`curved-parity-agent:${name}`)
    .digest("base64url")
    .slice(0, 32);
  return `crv_${body}`;
}

/** Inserts a project row, matching `createProject` defaults. */
export async function seedProject(
  client: Client,
  key: string,
  name: string,
): Promise<{ id: number }> {
  const { rows } = await client.query<{ id: number }>(
    "insert into projects (key, name) values ($1, $2) returning id",
    [key, name],
  );
  const row = rows[0];
  if (row === undefined) {
    throw new Error(`could not seed project ${key}`);
  }
  return row;
}

/**
 * Inserts an agent with a deterministic token, matching `createAgent`: only the
 * SHA-256 token hash is stored.
 */
export async function seedAgent(
  client: Client,
  name: string,
): Promise<{ token: string }> {
  const token = parityAgentToken(name);
  const hash = createHash("sha256").update(token, "utf8").digest("hex");
  await client.query(
    "insert into agents (name, token_hash) values ($1, $2)",
    [name, hash],
  );
  return { token };
}

export interface SeedIssueOptions {
  project: string;
  title: string;
  description?: string;
  status?: string;
  priority?: number;
  /** Parent issue key, already seeded in the same project. */
  parent?: string;
  isSpec?: boolean;
}

export interface SeededIssue {
  id: number;
  key: string;
  number: number;
  status: string;
}

/**
 * Inserts one issue and its `created` event exactly like `createIssue`: the
 * project's `next_number` advances, the key is derived from it, and the event
 * records the human actor and the starting status.
 */
export async function seedIssue(
  client: Client,
  options: SeedIssueOptions,
): Promise<SeededIssue> {
  const status = options.status ?? "backlog";
  const priority = options.priority ?? 3;
  const description = options.description ?? "";
  const isSpec = options.isSpec ?? false;

  await client.query("begin");
  try {
    const projectResult = await client.query<{
      id: number;
      key: string;
      next_number: number;
    }>(
      "select id, key, next_number from projects where key = $1 for update",
      [options.project],
    );
    const project = projectResult.rows[0];
    if (project === undefined) {
      throw new Error(`project ${options.project} is not seeded`);
    }

    let parentId: number | null = null;
    if (options.parent !== undefined) {
      const parent = await client.query<{ id: number }>(
        "select id from issues where key = $1",
        [options.parent],
      );
      parentId = parent.rows[0]?.id ?? null;
      if (parentId === null) {
        throw new Error(`parent issue ${options.parent} is not seeded`);
      }
    }

    const number = project.next_number;
    const key = `${project.key}-${number}`;
    const inserted = await client.query<{ id: number }>(
      `insert into issues
         (project_id, number, key, title, description, status, priority, parent_id, is_spec)
       values ($1, $2, $3, $4, $5, $6, $7, $8, $9)
       returning id`,
      [
        project.id,
        number,
        key,
        options.title,
        description,
        status,
        priority,
        parentId,
        isSpec,
      ],
    );
    const id = inserted.rows[0]?.id;
    if (id === undefined) {
      throw new Error(`could not seed issue ${key}`);
    }
    await client.query(
      "update projects set next_number = $1 where id = $2",
      [number + 1, project.id],
    );
    await client.query(
      `insert into issue_events
         (issue_id, kind, actor_type, from_status, to_status, body)
       values ($1, 'created', 'human', null, $2, null)`,
      [id, status],
    );
    await client.query("commit");
    return { id, key, number, status };
  } catch (error) {
    await client.query("rollback");
    throw error;
  }
}

/**
 * Seeds an already-seeded issue as claimed in progress by `agent`. This is the
 * one persisted claim state the fixtures need; other transitions go through the
 * CLI so the harness never restates the claim policy.
 */
export async function seedAgentClaim(
  client: Client,
  key: string,
  agent: string,
): Promise<void> {
  const found = await client.query<{
    id: number;
    status: string;
  }>("select id, status from issues where key = $1", [key]);
  const issue = found.rows[0];
  if (issue === undefined) {
    throw new Error(`issue ${key} is not seeded`);
  }
  await client.query(
    "update issues set status = 'in_progress', claimed_by = $1, updated_at = now() where id = $2",
    [agent, issue.id],
  );
  await client.query(
    `insert into issue_events
       (issue_id, kind, actor_type, from_status, to_status, body)
     values ($1, 'status', 'agent', $2, 'in_progress', null)`,
    [issue.id, issue.status],
  );
}

/** Inserts a project feature row, matching `createFeature` numbering. */
export async function seedFeature(
  client: Client,
  options: { project: string; title: string; description?: string },
): Promise<void> {
  await client.query(
    `insert into project_features (project_id, number, title, description)
     select p.id,
            coalesce((select max(number) from project_features f where f.project_id = p.id), 0) + 1,
            $2,
            $3
     from projects p
     where p.key = $1`,
    [options.project, options.title, options.description ?? ""],
  );
}

/**
 * Inserts a blocking relation and its `relation` event, matching `addRelation`
 * with the human actor.
 */
export async function seedRelation(
  client: Client,
  options: { blocking: string; blocked: string },
): Promise<void> {
  const ids = await client.query<{ key: string; id: number }>(
    "select key, id from issues where key = any($1::text[])",
    [[options.blocking, options.blocked]],
  );
  const byKey = new Map(ids.rows.map((row) => [row.key, row.id]));
  const blockingId = byKey.get(options.blocking);
  const blockedId = byKey.get(options.blocked);
  if (blockingId === undefined || blockedId === undefined) {
    throw new Error(
      `cannot seed relation: ${options.blocking} -> ${options.blocked}`,
    );
  }
  await client.query(
    "insert into issue_relations (blocking_issue_id, blocked_issue_id) values ($1, $2)",
    [blockingId, blockedId],
  );
  await client.query(
    `insert into issue_events
       (issue_id, kind, actor_type, from_status, to_status, body)
     values ($1, 'relation', 'human', null, null, $2)`,
    [
      blockedId,
      JSON.stringify({ blocking: options.blocking, blocked: options.blocked }),
    ],
  );
}

/** Inserts one WebAuthn credential with the current-domain RP ID. */
export async function seedPasskey(
  client: Client,
  options: {
    id: string;
    publicKey: number[];
    counter?: number;
    transports?: readonly string[];
    deviceType?: "singleDevice" | "multiDevice";
    backedUp?: boolean;
    nickname?: string;
    rpId?: string;
  },
): Promise<void> {
  await client.query(
    `insert into passkey_credentials
       (id, public_key, counter, transports, device_type, backed_up, nickname, rp_id)
     values ($1, $2, $3, $4, $5, $6, $7, $8)`,
    [
      options.id,
      Buffer.from(options.publicKey),
      options.counter ?? 0,
      options.transports ?? ["internal"],
      options.deviceType ?? "singleDevice",
      options.backedUp ?? false,
      options.nickname ?? "Phone",
      options.rpId ?? "localhost",
    ],
  );
}

/** Reads one issue's current status straight from the database. */
export async function issueStatus(
  client: Client,
  key: string,
): Promise<string | null> {
  const { rows } = await client.query<{ status: string }>(
    "select status from issues where key = $1",
    [key],
  );
  return rows[0]?.status ?? null;
}
