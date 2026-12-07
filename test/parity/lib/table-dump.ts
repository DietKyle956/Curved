import { createHash } from "node:crypto";
import pg from "pg";
import { normalizeValue } from "./normalize.ts";

/** One table's ordered contents as the differential comparator sees them. */
export interface TableDump {
  name: string;
  columns: string[];
  rows: Record<string, unknown>[];
}

/** Every public table plus the digest of their canonical JSON. */
export interface DatabaseDump {
  tables: TableDump[];
  digest: string;
}

/**
 * Columns that are not part of the compared state. `schema_migrations` keeps
 * its version rows, but the apply timestamp differs per database run.
 */
const EXCLUDED_COLUMNS: Readonly<Record<string, readonly string[]>> = {
  schema_migrations: ["applied_at"],
};

/**
 * Non-contract values that are random per database. Only the agent token hash
 * is random today: each database mints its own token for the same agent name.
 */
const NORMALIZED_CELLS: Readonly<
  Record<string, Readonly<Record<string, string>>>
> = {
  agents: { token_hash: "<token_hash>" },
};

const TOKEN_HASH_RE = /^[0-9a-f]{64}$/;

function quoteIdentifier(name: string): string {
  return `"${name.replaceAll('"', '""')}"`;
}

function sortKeys(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map((entry) => sortKeys(entry));
  }
  if (value !== null && typeof value === "object") {
    const sorted: Record<string, unknown> = {};
    for (const key of Object.keys(value).sort()) {
      sorted[key] = sortKeys((value as Record<string, unknown>)[key]);
    }
    return sorted;
  }
  return value;
}

/** Canonical JSON with recursively sorted object keys. */
export function canonicalJson(value: unknown): string {
  return JSON.stringify(sortKeys(value));
}

function normalizeCell(
  table: string,
  column: string,
  raw: unknown,
): unknown {
  const value = raw instanceof Date ? raw.toISOString() : raw;
  const marker = NORMALIZED_CELLS[table]?.[column];
  if (marker !== undefined && typeof value === "string" && TOKEN_HASH_RE.test(value)) {
    return marker;
  }
  return normalizeValue(value, column);
}

function normalizeRow(
  table: string,
  row: Record<string, unknown>,
): Record<string, unknown> {
  const normalized: Record<string, unknown> = {};
  for (const [column, raw] of Object.entries(row)) {
    normalized[column] = normalizeCell(table, column, raw);
  }
  return normalized;
}

/**
 * Dumps every public base table ordered by its primary key (or every column,
 * sorted, when a table has no primary key), normalizes contract-free values,
 * and returns a sha256 digest of the canonical JSON.
 */
export async function dumpDatabase(url: string): Promise<DatabaseDump> {
  const client = new pg.Client({ connectionString: url });
  await client.connect();
  try {
    const tableResult = await client.query<{ table_name: string }>(
      `select table_name
         from information_schema.tables
        where table_schema = 'public'
          and table_type = 'BASE TABLE'
        order by table_name`,
    );

    const primaryKeyResult = await client.query<{
      table_name: string;
      column_name: string;
    }>(
      `select tc.table_name, kcu.column_name
         from information_schema.table_constraints tc
         join information_schema.key_column_usage kcu
           on kcu.constraint_name = tc.constraint_name
          and kcu.constraint_schema = tc.constraint_schema
          and kcu.table_name = tc.table_name
        where tc.constraint_type = 'PRIMARY KEY'
          and tc.table_schema = 'public'
        order by tc.table_name, kcu.ordinal_position`,
    );
    const primaryKeys = new Map<string, string[]>();
    for (const row of primaryKeyResult.rows) {
      const columns = primaryKeys.get(row.table_name) ?? [];
      columns.push(row.column_name);
      primaryKeys.set(row.table_name, columns);
    }

    const columnResult = await client.query<{
      table_name: string;
      column_name: string;
    }>(
      `select table_name, column_name
         from information_schema.columns
        where table_schema = 'public'
        order by table_name, ordinal_position`,
    );
    const columnsByTable = new Map<string, string[]>();
    for (const row of columnResult.rows) {
      const columns = columnsByTable.get(row.table_name) ?? [];
      columns.push(row.column_name);
      columnsByTable.set(row.table_name, columns);
    }

    const tables: TableDump[] = [];
    for (const { table_name: name } of tableResult.rows) {
      const excluded = new Set(EXCLUDED_COLUMNS[name] ?? []);
      const columns = (columnsByTable.get(name) ?? []).filter(
        (column) => !excluded.has(column),
      );
      const primaryKey = (primaryKeys.get(name) ?? []).filter(
        (column) => !excluded.has(column),
      );
      const orderBy =
        primaryKey.length > 0 ? primaryKey : [...columns].sort();

      const select = columns.length === 0 ? "*" : columns.map(quoteIdentifier).join(", ");
      const orderClause =
        orderBy.length === 0
          ? ""
          : ` order by ${orderBy.map(quoteIdentifier).join(", ")}`;
      const result = await client.query(
        `select ${select} from ${quoteIdentifier(name)}${orderClause}`,
      );

      tables.push({
        name,
        columns,
        rows: result.rows.map((row: Record<string, unknown>) =>
          normalizeRow(name, row),
        ),
      });
    }

    return {
      tables,
      digest: createHash("sha256")
        .update(canonicalJson({ tables }))
        .digest("hex"),
    };
  } finally {
    await client.end();
  }
}
