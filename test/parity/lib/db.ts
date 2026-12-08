import { existsSync } from "node:fs";
import { resolve } from "node:path";
import pg from "pg";
import { runCli } from "./command.ts";

/** A throwaway database owned by one parity case. */
export interface ParityDatabase {
  name: string;
  url: string;
}

const PARITY_DATABASE_PREFIX = "curved_parity_";
const ADMIN_DATABASE = "postgres";
const MAX_IDENTIFIER_LENGTH = 63;

let dotEnvLoaded = false;

/**
 * Loads the working-directory `.env` without overriding real variables, the
 * same way the composition roots do. Parity libraries are imported outside a
 * composition root, so they must not depend on the caller exporting every
 * variable first.
 */
function loadDotEnv(): void {
  if (dotEnvLoaded) {
    return;
  }
  dotEnvLoaded = true;
  const envFile = resolve(process.cwd(), ".env");
  if (existsSync(envFile)) {
    process.loadEnvFile(envFile);
  }
}

/**
 * The server and credentials used for parity databases: TEST_DATABASE_URL when
 * present, otherwise DATABASE_URL. The selected database name is ignored.
 */
function serverUrl(): string {
  loadDotEnv();
  const url =
    process.env.TEST_DATABASE_URL?.trim() ||
    process.env.DATABASE_URL?.trim();
  if (url === undefined || url === "") {
    throw new Error(
      "TEST_DATABASE_URL (or DATABASE_URL) is required to create a parity database",
    );
  }
  return url;
}

function quoteIdentifier(name: string): string {
  return `"${name.replaceAll('"', '""')}"`;
}

function adminUrlFor(url: URL): string {
  const admin = new URL(url.toString());
  admin.pathname = `/${ADMIN_DATABASE}`;
  return admin.toString();
}

function assertParityDatabaseName(name: string): void {
  if (!name.startsWith(PARITY_DATABASE_PREFIX)) {
    throw new Error(
      `Refusing to use database "${name}": the name must start with "${PARITY_DATABASE_PREFIX}"`,
    );
  }
}

function sanitizeLabel(label: string | undefined): string {
  if (label === undefined) {
    return "";
  }
  return label
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "");
}

/**
 * Builds `curved_parity_<pid>_<epoch>[_label]`. The label is lowercased and
 * reduced to `[a-z0-9_]` so the name is always a safe Postgres identifier.
 */
export function parityDatabaseName(label?: string): string {
  const suffix = sanitizeLabel(label);
  const base = `${PARITY_DATABASE_PREFIX}${process.pid}_${Date.now()}`;
  const name = suffix === "" ? base : `${base}_${suffix}`;
  return name.slice(0, MAX_IDENTIFIER_LENGTH);
}

/**
 * Applies every migration through the Rust binary's `migrate` subcommand
 * (`CURVED_CLI_BIN`, default `target/release/curved`). The Node runner was
 * retired in CRV-39; only the exit status is contract, never stdout.
 */
async function migrateParityDatabase(database: ParityDatabase): Promise<void> {
  const result = await runCli(["migrate"], {
    env: { DATABASE_URL: database.url },
    timeoutMs: 120_000,
  });
  if (result.code !== 0) {
    throw new Error(
      `curved migrate failed for ${database.name} with exit ${String(result.code)}\n${result.stderr.trimEnd()}`,
    );
  }
}

/**
 * Creates the database on the TEST_DATABASE_URL server and returns its URL.
 * No migrations are applied here; migration is opt-in for empty fixtures.
 */
async function createParityDatabaseNamed(
  name: string,
  migrate: boolean,
): Promise<ParityDatabase> {
  assertParityDatabaseName(name);

  const server = new URL(serverUrl());
  const target = new URL(server.toString());
  target.pathname = `/${encodeURIComponent(name)}`;
  const databaseUrl = target.toString();

  const admin = new pg.Client({ connectionString: adminUrlFor(server) });
  await admin.connect();
  try {
    const existing = await admin.query(
      "select 1 from pg_database where datname = $1",
      [name],
    );
    if (existing.rowCount === 0) {
      await admin.query(`create database ${quoteIdentifier(name)}`);
    }
  } finally {
    await admin.end();
  }

  const database: ParityDatabase = { name, url: databaseUrl };
  if (!migrate) {
    return database;
  }

  try {
    await migrateParityDatabase(database);
  } catch (error) {
    await dropParityDatabase(database).catch(() => undefined);
    throw error;
  }
  return database;
}

/** Creates a parity database and applies every migration. */
export function createParityDatabase(label?: string): Promise<ParityDatabase> {
  return createParityDatabaseNamed(parityDatabaseName(label), true);
}

/** Creates a parity database with no schema at all. */
export function createEmptyParityDatabase(
  label?: string,
): Promise<ParityDatabase> {
  return createParityDatabaseNamed(parityDatabaseName(label), false);
}

/**
 * Truncates every public base table except `schema_migrations` with
 * `RESTART IDENTITY CASCADE`, leaving the migration ledger intact.
 */
export async function resetParityDatabase(
  database: ParityDatabase,
): Promise<void> {
  assertParityDatabaseName(database.name);

  const client = new pg.Client({ connectionString: database.url });
  await client.connect();
  try {
    const { rows } = await client.query<{ table_name: string }>(
      `select table_name
       from information_schema.tables
       where table_schema = 'public'
         and table_type = 'BASE TABLE'
         and table_name <> 'schema_migrations'
       order by table_name`,
    );
    if (rows.length === 0) {
      return;
    }
    const tables = rows
      .map((row) => quoteIdentifier(row.table_name))
      .join(", ");
    await client.query(
      `truncate table ${tables} restart identity cascade`,
    );
  } finally {
    await client.end();
  }
}

/** Terminates backends connected to the database, then drops it. */
export async function dropParityDatabase(
  database: ParityDatabase,
): Promise<void> {
  assertParityDatabaseName(database.name);

  const admin = new pg.Client({
    connectionString: adminUrlFor(new URL(database.url)),
  });
  await admin.connect();
  try {
    await admin.query(
      `select pg_terminate_backend(pid)
       from pg_stat_activity
       where datname = $1 and pid <> pg_backend_pid()`,
      [database.name],
    );
    await admin.query(
      `drop database if exists ${quoteIdentifier(database.name)} with (force)`,
    );
  } finally {
    await admin.end();
  }
}

/**
 * Creates a parity database, runs `fn`, and always drops it. The caller's error
 * wins over a cleanup error, so a failed assertion is never masked by a drop.
 */
export async function withParityDatabase<T>(
  fn: (database: ParityDatabase) => Promise<T> | T,
  options: { label?: string; migrate?: boolean } = {},
): Promise<T> {
  const database =
    options.migrate === false
      ? await createEmptyParityDatabase(options.label)
      : await createParityDatabase(options.label);

  let result: T;
  try {
    result = await fn(database);
  } catch (error) {
    await dropParityDatabase(database).catch(() => undefined);
    throw error;
  }
  await dropParityDatabase(database);
  return result;
}
