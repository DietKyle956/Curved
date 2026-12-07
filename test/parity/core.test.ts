import assert from "node:assert/strict";
import { test } from "node:test";
import pg from "pg";
import {
  createParityDatabase,
  dropParityDatabase,
  parityDatabaseName,
  resetParityDatabase,
} from "./lib/db.ts";
import {
  AGENT_TOKEN_RE,
  NONCE_RE,
  assertNonceShape,
  assertTimestampShape,
  assertTokenShape,
  captureResponse,
  normalizeHeaders,
  normalizeJsonText,
  normalizeRawText,
  normalizeSetCookie,
  normalizeValue,
} from "./lib/normalize.ts";
import { acceptDifference, loadDivergences } from "./lib/divergences.ts";
import { runCli } from "./lib/command.ts";

const TIMESTAMP = "2026-01-02T03:04:05.678Z";
const TOKEN = `crv_${"Ab_9".repeat(8)}`;
const NONCE = `${"Z".repeat(31)}-`;

function adminConnectionString(databaseUrl: string): string {
  const url = new URL(databaseUrl);
  url.pathname = "/postgres";
  return url.toString();
}

test("normalizeValue replaces valid shapes without reordering", () => {
  assert.match(TOKEN, AGENT_TOKEN_RE);
  assert.match(NONCE, NONCE_RE);

  const source = {
    at: TIMESTAMP,
    token: TOKEN,
    challengeId: NONCE,
    challenge: NONCE,
    list: [3, 1, 2],
    nested: { createdAt: TIMESTAMP, label: "keep" },
  };

  const normalized = normalizeValue(source) as Record<string, unknown>;
  assert.deepEqual(normalized, {
    at: "<timestamp>",
    token: "<token>",
    challengeId: "<nonce>",
    challenge: "<nonce>",
    list: [3, 1, 2],
    nested: { createdAt: "<timestamp>", label: "keep" },
  });
  assert.deepEqual(Object.keys(normalized), [
    "at",
    "token",
    "challengeId",
    "challenge",
    "list",
    "nested",
  ]);
  assert.deepEqual(normalized.list, [3, 1, 2]);

  const wrongKey = normalizeValue({ other: TOKEN }) as { other: string };
  assert.equal(wrongKey.other, TOKEN);
});

test("shape assertions reject malformed timestamps, tokens, and nonces", () => {
  assert.throws(
    () => assertTimestampShape("2026-01-02T03:04:05Z"),
    /ISO-8601/,
  );
  assert.throws(
    () => assertTokenShape(`crv_${"a".repeat(31)}`),
    /agent token/,
  );
  assert.throws(() => assertNonceShape("short"), /base64url/);
});

test("raw and JSON text normalization validates shapes", () => {
  const raw = `created ${TIMESTAMP}; token ${TOKEN}; cookie curved_session=${NONCE}; Path=/`;
  assert.equal(
    normalizeRawText(raw),
    "created <timestamp>; token <token>; cookie curved_session=<nonce>; Path=/",
  );
  assert.throws(() => normalizeRawText("token crv_short"), /agent token/);
  assert.throws(
    () => normalizeRawText("curved_session=short; Path=/"),
    /base64url/,
  );

  const json = normalizeJsonText(
    JSON.stringify({ z: 1, a: TIMESTAMP, list: [3, 1, 2] }),
  );
  assert.equal(
    json,
    '{\n  "z": 1,\n  "a": "<timestamp>",\n  "list": [\n    3,\n    1,\n    2\n  ]\n}\n',
  );
});

test("header allowlist and session cookie normalization", () => {
  const cookie = `curved_session=${NONCE}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000; Secure`;
  assert.equal(
    normalizeSetCookie(cookie),
    "curved_session=<nonce>; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000; Secure",
  );

  const headers = new Headers();
  headers.set("content-type", "application/json; charset=utf-8");
  headers.set("cache-control", "no-store");
  headers.set("date", "Mon, 07 Dec 2026 00:00:00 GMT");
  headers.set("content-length", "42");
  headers.set("connection", "keep-alive");
  headers.set("keep-alive", "timeout=5");
  headers.set("transfer-encoding", "chunked");
  headers.set("location", "/issues/PAR-1");
  headers.set("x-accel-buffering", "no");
  headers.append("set-cookie", cookie);

  const normalized = normalizeHeaders(headers);
  assert.deepEqual(normalized, {
    "content-type": "application/json; charset=utf-8",
    "cache-control": "no-store",
    "set-cookie": [
      "curved_session=<nonce>; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000; Secure",
    ],
    location: "/issues/PAR-1",
    "x-accel-buffering": "no",
  });
  for (const dropped of [
    "date",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
  ]) {
    assert.equal(dropped in normalized, false, dropped);
  }
});

test("captureResponse normalizes JSON and rejects SSE", async () => {
  const response = new Response(
    JSON.stringify({ at: TIMESTAMP, token: TOKEN, challenge: NONCE }),
    {
      status: 201,
      headers: { "content-type": "application/json" },
    },
  );
  const captured = await captureResponse(response);
  assert.equal(captured.status, 201);
  assert.deepEqual(JSON.parse(captured.body), {
    at: "<timestamp>",
    token: "<token>",
    challenge: "<nonce>",
  });
  assert.ok(captured.body.endsWith("\n"));

  const textResponse = new Response(`at ${TIMESTAMP}`, {
    headers: { "content-type": "text/plain" },
  });
  assert.equal((await captureResponse(textResponse)).body, "at <timestamp>");

  await assert.rejects(
    captureResponse(
      new Response("", { headers: { "content-type": "text/event-stream" } }),
    ),
    /text\/event-stream/,
  );
});

test("parity database names use the pid, epoch, and a sanitized label", () => {
  const name = parityDatabaseName("Core Roundtrip!");
  assert.match(
    name,
    new RegExp(`^curved_parity_${process.pid}_\\d+_core_roundtrip$`),
  );
  assert.equal(name.includes(" "), false);
});

test("parity database roundtrip resets identity and drops", async () => {
  const database = await createParityDatabase("Core Roundtrip!");
  assert.match(
    database.name,
    new RegExp(`^curved_parity_${process.pid}_\\d+_core_roundtrip$`),
  );

  try {
    const client = new pg.Client({ connectionString: database.url });
    await client.connect();
    try {
      const inserted = await client.query<{ id: number }>(
        "insert into projects (key, name) values ('PAR', 'Parity') returning id",
      );
      assert.equal(inserted.rows[0]?.id, 1);

      const ledger = await client.query<{ count: number }>(
        "select count(*)::int as count from schema_migrations",
      );
      assert.ok((ledger.rows[0]?.count ?? 0) > 0);

      await resetParityDatabase(database);

      const projects = await client.query<{ count: number }>(
        "select count(*)::int as count from projects",
      );
      assert.equal(projects.rows[0]?.count, 0);

      const ledgerAfter = await client.query<{ count: number }>(
        "select count(*)::int as count from schema_migrations",
      );
      assert.ok((ledgerAfter.rows[0]?.count ?? 0) > 0);

      const reinserted = await client.query<{ id: number }>(
        "insert into projects (key, name) values ('PAR', 'Parity') returning id",
      );
      assert.equal(reinserted.rows[0]?.id, 1);
    } finally {
      await client.end();
    }
  } finally {
    await dropParityDatabase(database);
  }

  const admin = new pg.Client({
    connectionString: adminConnectionString(database.url),
  });
  await admin.connect();
  try {
    const remaining = await admin.query(
      "select 1 from pg_database where datname = $1",
      [database.name],
    );
    assert.equal(remaining.rowCount, 0);
  } finally {
    await admin.end();
  }
});

test("parity database helpers refuse non-parity names", async () => {
  const impostor = {
    name: "curved_test_impostor",
    url: "postgres://curved:curved@127.0.0.1:55432/curved_test",
  };
  await assert.rejects(
    () => resetParityDatabase(impostor),
    /must start with "curved_parity_"/,
  );
  await assert.rejects(
    () => dropParityDatabase(impostor),
    /must start with "curved_parity_"/,
  );
});

test("divergence parser loads required entries and enforces direction", () => {
  const entries = loadDivergences();

  const migration = entries.find(
    (entry) =>
      entry.surface === "migration" &&
      entry.case === "migrate-output" &&
      entry.field === "stdout",
  );
  assert.ok(migration);
  assert.equal(migration.expected, "<applied-lines>");
  assert.equal(migration.actual, "<version-list>");
  assert.equal(migration.authority, "SPEC decision 7");

  const cli = entries.filter(
    (entry) =>
      entry.surface === "cli" && entry.case === "help-with-invalid-port",
  );
  assert.deepEqual(
    cli.map((entry) => entry.field).sort(),
    ["code", "stderr", "stdout"],
  );
  assert.ok(
    cli.every((entry) => entry.authority === "SPEC decision 19"),
  );
  assert.ok(
    cli.some(
      (entry) =>
        entry.field === "code" &&
        entry.expected === "1" &&
        entry.actual === "0",
    ),
  );
  assert.ok(
    cli.some(
      (entry) =>
        entry.field === "stdout" &&
        entry.expected === "" &&
        entry.actual === "<help-output>",
    ),
  );
  assert.ok(
    cli.some(
      (entry) =>
        entry.field === "stderr" &&
        entry.expected.includes("PORT") &&
        entry.actual === "<empty>",
    ),
  );

  const accepted = acceptDifference(
    "migration",
    "migrate-output",
    "stdout",
    "applied 0001_projects\napplied 0002_issues\n",
    "0001_projects, 0002_issues\n",
  );
  assert.equal(accepted.accepted, true);
  assert.equal(accepted.divergence?.authority, "SPEC decision 7");

  const unlisted = acceptDifference("cli", "not-listed", "stdout", "a", "b");
  assert.equal(unlisted.accepted, false);
  assert.match(unlisted.reason ?? "", /no divergence entry/);

  const wrongDirection = acceptDifference(
    "migration",
    "migrate-output",
    "stdout",
    "0001_projects, 0002_issues\n",
    "applied 0001_projects\napplied 0002_issues\n",
  );
  assert.equal(wrongDirection.accepted, false);
  assert.match(wrongDirection.reason ?? "", /records expected/);

  const help = acceptDifference(
    "cli",
    "help-with-invalid-port",
    "stdout",
    "",
    "Usage: curved <command> [options]\n",
  );
  assert.equal(help.accepted, true);
  const config = acceptDifference(
    "cli",
    "help-with-invalid-port",
    "stderr",
    'PORT must be an integer between 1 and 65535, got "invalid"',
    "",
  );
  assert.equal(config.accepted, true);
  const notHelp = acceptDifference(
    "cli",
    "help-with-invalid-port",
    "stdout",
    "",
    "unexpected output",
  );
  assert.equal(notHelp.accepted, false);

  const equal = acceptDifference("anything", "anything", "anything", "same", "same");
  assert.equal(equal.accepted, true);
  assert.equal(equal.divergence, undefined);
});

test("runCli --help exits 0 and starts with the usage line", async () => {
  const result = await runCli(["--help"]);
  assert.equal(result.code, 0, result.stderr);
  assert.ok(
    result.stdout.startsWith("Usage: curved"),
    result.stdout.slice(0, 120),
  );
});
