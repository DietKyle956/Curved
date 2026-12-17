#!/usr/bin/env node
// End-to-end acceptance gate for every non-browser entry point (LAS-155).
// Plain Node ESM: one throwaway database, one Rust app behind Caddy, one check
// table. Every HTTP leg enters through Caddy, so the gate exercises the
// deployed routing; deploy/routes.caddy forwards every path to the single
// `curved serve` process: the read paths, the session routes, the project and
// feature writes, the issue create/patch/label/unblock writes, the B5 agent
// flow (issue transition/comments/relations/block/release and claim-next), the
// B7 GitHub webhook, the B8 server-sent events, the B9 SPA shell and static
// assets, and the B10 passkey routes.
//
// The gate never touches the default `curved` database's rows: it captures a
// per-table digest of them up front, runs every leg against
// `curved_acceptance_<pid>_<epoch>`, drops that database again, and fails when
// any default row changed. `--keep` skips the drop and prints the name.
import { spawn } from "node:child_process";
import { createHmac, randomBytes } from "node:crypto";
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import pg from "pg";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
/** The CLI legs and the app process both drive the Rust binary. */
const CLI_BIN = process.env.CURVED_CLI_BIN?.trim() || resolve(ROOT, "target/release/curved");
/** The same edge image the deployment runs, pinned in deploy/docker-compose.yml. */
const CADDY_IMAGE = "caddy:2.10-alpine";
/** The checked-in route table; the acceptance Caddy imports this exact file. */
const ROUTES_SNIPPET = resolve(ROOT, "deploy/routes.caddy");
const DEFAULT_DATABASE_URL = "postgres://curved:curved@127.0.0.1:55432/curved";
const ADMIN_DATABASE = "postgres";
const ACCEPTANCE_PREFIX = "curved_acceptance_";
/** Every table the schema owns; the gate must not write a single row of them. */
const GUARDED_TABLES = [
  "projects",
  "issues",
  "issue_events",
  "agents",
  "labels",
  "issue_labels",
  "issue_relations",
  "schema_migrations",
];
const PROJECT_KEY = "TAC";
/**
 * A credential whose `rp_id` is NULL models a passkey registered before the
 * RP-ID scoping migration. The sign-in-only leg needs exactly one such row to
 * prove the page never offers it; the main browser leg then registers its own
 * passkey and still finds a single usable row.
 */
const LEGACY_PASSKEY_ID = "acceptance-legacy";
const EXPECTED_MCP_TOOLS = [
  "add_relation",
  "claim_next",
  "comment",
  "create_feature",
  "create_issue",
  "get_issue",
  "list_features",
  "list_ready",
  "mark_blocked",
  "release_claim",
  "remove_relation",
  "submit_for_review",
  "create_project",
  "delete_project",
  "get_me",
  "get_project",
  "list_issues",
  "list_projects",
  "move_feature",
  "move_issue",
  "set_issue_labels",
  "unblock_issue",
  "update_issue",
  "update_project",
];
const SERVER_READY_TIMEOUT_MS = 20_000;
const HTTP_REQUEST_TIMEOUT_MS = 15_000;
const MCP_RESPONSE_TIMEOUT_MS = 20_000;
const MCP_EXIT_TIMEOUT_MS = 15_000;
const SSE_READY_TIMEOUT_MS = 5_000;
const SSE_CHANGE_TIMEOUT_MS = 1_000;
const STOP_GRACE_MS = 5_000;
const CHILD_TIMEOUT_MS = 60_000;
/** Bound on the app's retained stdout; the request log is one line per request. */
const LOG_RETAIN_LIMIT = 200_000;
/** How long a request-log line may take to appear after its response finished. */
const LOG_WAIT_TIMEOUT_MS = 5_000;
/**
 * A path no route answers, so the app's constant 404 proves the direct
 * listener responded. The probe uses POST: every non-API GET reaches the B9
 * SPA, which would answer 200 instead of the constant 404.
 */
const OWNER_PROBE_PATH = "/__acceptance_owner_probe__";
/**
 * Backlog rows seeded before the browser leg. With the palette's action rows
 * they overflow the panel's `calc(100dvh - 12vh - 1rem)` height at the browser
 * leg's 390x844 viewport, which is what the palette scroll assertion needs.
 */
const PALETTE_FILLER_ISSUES = 24;

const USAGE = `Usage: node scripts/acceptance.mjs [--skip-browser] [--keep]

  --skip-browser   Skip the browser leg (scripts/acceptance-browser.mjs).
  --keep           Keep the throwaway database and print its name.

The gate starts one 'curved serve' process behind the pinned Caddy image, which
imports deploy/routes.caddy and forwards every path to that one app. It starts
from a throwaway database, so the local 'curved' database rows are never
touched: scripts/acceptance.sh starts Postgres without applying migrations
(db.sh --no-migrate), because this file migrates the throwaway database itself
and captures the safety digests before any schema write.

Legs: database, cli, mcp, server, http+sse, webhook, palette-seed, browser.
`;

/** One failed check; the scorer never swallows these. */
class AcceptanceFailure extends Error {
  constructor(leg, reason) {
    super(reason);
    this.name = "AcceptanceFailure";
    this.leg = leg;
  }
}

let checks = 0;
/** Children still alive, with whether they lead their own process group. */
const supervised = new Map();
/** Extra teardown owned by a started child: temp files, the Caddy container. */
const cleanupSteps = [];

function log(line) {
  process.stdout.write(`${line}\n`);
}

function pass(leg, detail) {
  log(`PASS ${leg}: ${detail}`);
}

function assert(leg, condition, reason) {
  if (!condition) {
    throw new AcceptanceFailure(leg, reason);
  }
  checks += 1;
}

function truncate(text, limit = 600) {
  const flat = text.trim();
  return flat.length <= limit ? flat : `${flat.slice(0, limit)}...`;
}

function describe(result) {
  const parts = [];
  if (result.timedOut) {
    parts.push("timed out");
  }
  if (result.stdout.trim() !== "") {
    parts.push(`stdout ${JSON.stringify(truncate(result.stdout))}`);
  }
  if (result.stderr.trim() !== "") {
    parts.push(`stderr ${JSON.stringify(truncate(result.stderr))}`);
  }
  return parts.length === 0 ? "no output" : parts.join("; ");
}

function delay(ms) {
  return new Promise((done) => {
    const timer = setTimeout(done, ms);
    // A losing race timer must never keep the process alive after a green run.
    timer.unref();
  });
}

function supervise(child, detached) {
  supervised.set(child, detached);
  child.once("close", () => supervised.delete(child));
  return child;
}

function signalChild(child, detached, signal) {
  if (detached && typeof child.pid === "number") {
    try {
      process.kill(-child.pid, signal);
      return;
    } catch {
      // Fall through to the direct kill below.
    }
  }
  try {
    child.kill(signal);
  } catch {
    // The process is already gone.
  }
}

async function stopChild(child, detached) {
  const running = child.exitCode === null && child.signalCode === null;
  if (!running) {
    if (detached) {
      // The leader is gone, but a process-group member may still be alive.
      signalChild(child, true, "SIGTERM");
    }
    return;
  }
  const closed = new Promise((done) => child.once("close", done));
  signalChild(child, detached, "SIGTERM");
  const stopped = await Promise.race([
    closed.then(() => true),
    delay(STOP_GRACE_MS).then(() => false),
  ]);
  if (!stopped) {
    signalChild(child, detached, "SIGKILL");
    await Promise.race([closed, delay(STOP_GRACE_MS)]);
  }
}

function withTimeout(promise, timeoutMs, leg, label) {
  return new Promise((resolvePromise, rejectPromise) => {
    const timer = setTimeout(() => {
      rejectPromise(
        new AcceptanceFailure(leg, `${label} timed out after ${timeoutMs}ms`),
      );
    }, timeoutMs);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolvePromise(value);
      },
      (error) => {
        clearTimeout(timer);
        rejectPromise(error);
      },
    );
  });
}

function parseArgs(argv) {
  const options = {
    skipBrowser: false,
    keep: false,
  };
  for (const arg of argv) {
    if (arg === "--skip-browser") {
      options.skipBrowser = true;
      continue;
    }
    if (arg === "--keep") {
      options.keep = true;
      continue;
    }
    if (arg === "--help" || arg === "-h") {
      process.stdout.write(USAGE);
      process.exit(0);
    }
    process.stderr.write(
      `acceptance: unknown argument ${JSON.stringify(arg)}\n\n${USAGE}`,
    );
    process.exit(2);
  }
  return options;
}

/** Reads a single key out of the repo `.env`, mimicking `loadConfig`. */
function envFileValue(key) {
  const path = resolve(ROOT, ".env");
  if (!existsSync(path)) {
    return undefined;
  }
  for (const raw of readFileSync(path, "utf8").split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    const separator = line.indexOf("=");
    if (separator === -1) {
      continue;
    }
    if (line.slice(0, separator).trim() !== key) {
      continue;
    }
    const value = line.slice(separator + 1).trim();
    return value.replace(/^["']/, "").replace(/["']$/, "");
  }
  return undefined;
}

function defaultDatabaseUrl() {
  const fromEnv = process.env.DATABASE_URL?.trim();
  if (fromEnv !== undefined && fromEnv !== "") {
    return fromEnv;
  }
  const fromFile = envFileValue("DATABASE_URL");
  return fromFile !== undefined && fromFile !== "" ? fromFile : DEFAULT_DATABASE_URL;
}

function urlWithDatabase(databaseUrl, name) {
  const url = new URL(databaseUrl);
  url.pathname = `/${encodeURIComponent(name)}`;
  return url.toString();
}

function quoteIdentifier(name) {
  return `"${name.replaceAll('"', '""')}"`;
}

function isMissingTable(error) {
  return error?.code === "42P01";
}

/**
 * Per-table digests (`count(*)` plus md5 of the ordered row text) of the
 * tables the gate promises not to touch. A table that does not exist yet is
 * reported as absent instead of silently skipped: a delete plus an insert
 * keeps `count(*)` equal, the digest does not.
 */
async function captureDigests(databaseUrl) {
  const client = new pg.Client({ connectionString: databaseUrl });
  await client.connect();
  try {
    const tables = {};
    const absent = [];
    for (const table of GUARDED_TABLES) {
      try {
        const result = await client.query(
          `select count(*)::int as rows,
                  coalesce(md5(string_agg(entry.row_text, E'\\n' order by entry.row_text)), '') as digest
             from (select row_value::text as row_text
                     from ${quoteIdentifier(table)} row_value) entry`,
        );
        const row = result.rows[0];
        tables[table] = { rows: row.rows, digest: row.digest };
      } catch (error) {
        if (isMissingTable(error)) {
          absent.push(table);
          continue;
        }
        throw error;
      }
    }
    return { tables, absent };
  } finally {
    await client.end();
  }
}

function diffDigests(before, after) {
  const changed = [];
  const names = new Set([
    ...Object.keys(before.tables),
    ...Object.keys(after.tables),
  ]);
  for (const table of names) {
    const was = before.tables[table];
    const now = after.tables[table];
    if (was === undefined && now === undefined) {
      continue;
    }
    if (was === undefined || now === undefined) {
      changed.push(`${table} ${was === undefined ? "appeared" : "vanished"}`);
      continue;
    }
    if (was.rows !== now.rows || was.digest !== now.digest) {
      changed.push(
        `${table} ${was.rows} rows/${was.digest.slice(0, 12)} -> ${now.rows} rows/${now.digest.slice(0, 12)}`,
      );
    }
  }
  return changed;
}

async function createDatabase(adminUrl, name) {
  const client = new pg.Client({ connectionString: adminUrl });
  await client.connect();
  try {
    const existing = await client.query(
      "select 1 from pg_database where datname = $1",
      [name],
    );
    if (existing.rowCount > 0) {
      await client.query(
        `drop database if exists ${quoteIdentifier(name)} with (force)`,
      );
    }
    await client.query(`create database ${quoteIdentifier(name)}`);
  } finally {
    await client.end();
  }
}

async function dropDatabase(adminUrl, name) {
  const client = new pg.Client({ connectionString: adminUrl });
  await client.connect();
  try {
    await client.query(
      `select pg_terminate_backend(pid) from pg_stat_activity
       where datname = $1 and pid <> pg_backend_pid()`,
      [name],
    );
    await client.query(
      `drop database if exists ${quoteIdentifier(name)} with (force)`,
    );
  } finally {
    await client.end();
  }
}

/** Runs a command to completion, capturing stdout and stderr. */
function execCapture(file, args, options = {}) {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = spawn(file, args, {
      cwd: ROOT,
      env: { ...process.env, ...(options.env ?? {}) },
      stdio: ["ignore", "pipe", "pipe"],
    });
    supervise(child, false);
    let stdout = "";
    let stderr = "";
    let timedOut = false;
    const timeoutMs = options.timeoutMs ?? CHILD_TIMEOUT_MS;
    const timer = setTimeout(() => {
      timedOut = true;
      signalChild(child, false, "SIGKILL");
    }, timeoutMs);
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
      if (options.echo) {
        process.stdout.write(chunk);
      }
    });
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
      if (options.echo) {
        process.stderr.write(chunk);
      }
    });
    child.once("error", (error) => {
      clearTimeout(timer);
      rejectPromise(error);
    });
    child.once("close", (code, signal) => {
      clearTimeout(timer);
      resolvePromise({ code, signal, stdout, stderr, timedOut });
    });
  });
}

async function runCli(databaseUrl, args, token) {
  return execCapture(CLI_BIN, args, {
    env: {
      DATABASE_URL: databaseUrl,
      CURVED_AGENT_TOKEN: token ?? "",
    },
    timeoutMs: CHILD_TIMEOUT_MS,
    echo: true,
  });
}

function expectStdout(leg, result, command, expected) {
  assert(leg, result.code === 0, `${command} exited ${result.code}: ${describe(result)}`);
  assert(
    leg,
    result.stdout === expected,
    `${command} printed ${JSON.stringify(result.stdout)}, expected ${JSON.stringify(expected)}`,
  );
}

/** Runs a `--json` CLI command and returns its parsed stdout. */
function readCliJson(leg, result, command) {
  assert(leg, result.code === 0, `${command} exited ${result.code}: ${describe(result)}`);
  try {
    return JSON.parse(result.stdout);
  } catch {
    throw new AcceptanceFailure(
      leg,
      `${command} printed non-JSON stdout ${JSON.stringify(truncate(result.stdout))}`,
    );
  }
}

function expectFailure(leg, result, command, code, stderrPrefix) {
  assert(
    leg,
    result.code === code,
    `${command} exited ${result.code}, expected ${code}: ${describe(result)}`,
  );
  assert(
    leg,
    result.stderr.startsWith(stderrPrefix),
    `${command} stderr was ${JSON.stringify(truncate(result.stderr))}, expected it to start with ${JSON.stringify(stderrPrefix)}`,
  );
}

/** Splits `ready` output into its issue rows and its `busy:` line. */
function readReady(leg, result) {
  assert(leg, result.code === 0, `ready exited ${result.code}: ${describe(result)}`);
  const lines = result.stdout.split("\n").filter((line) => line !== "");
  const busyLine = lines.find((line) => line.startsWith("busy: "));
  assert(
    leg,
    busyLine !== undefined,
    `ready printed no busy line: ${JSON.stringify(result.stdout)}`,
  );
  const rows = lines.filter((line) => line !== busyLine);
  return { rows, busy: busyLine.slice("busy: ".length) };
}

async function cliLeg(databaseUrl) {
  const leg = "cli";

  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", PROJECT_KEY, "Acceptance"]),
    "project add",
    `created project ${PROJECT_KEY} (Acceptance)\n`,
  );

  const shown = readCliJson(
    leg,
    await runCli(databaseUrl, ["project", "show", PROJECT_KEY, "--json"]),
    "project show",
  );
  assert(
    leg,
    shown.key === PROJECT_KEY && shown.name === "Acceptance",
    `project show key/name was ${JSON.stringify({ key: shown.key, name: shown.name })}`,
  );
  assert(
    leg,
    shown.status === "planned",
    `project show status was ${JSON.stringify(shown.status)}`,
  );
  assert(leg, shown.summary === "", `project show summary was ${JSON.stringify(shown.summary)}`);
  assert(
    leg,
    shown.description === "",
    `project show description was ${JSON.stringify(shown.description)}`,
  );
  assert(leg, shown.priority === null, `project show priority was ${JSON.stringify(shown.priority)}`);
  assert(leg, shown.startDate === null, `project show startDate was ${JSON.stringify(shown.startDate)}`);
  assert(leg, shown.targetDate === null, `project show targetDate was ${JSON.stringify(shown.targetDate)}`);
  assert(leg, shown.archivedAt === null, `project show archivedAt was ${JSON.stringify(shown.archivedAt)}`);
  assert(
    leg,
    shown.progress?.total === 0 && shown.progress?.done === 0,
    `project show progress was ${JSON.stringify(shown.progress)}`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "list"]),
    "project list",
    `${PROJECT_KEY}\tAcceptance\tplanned\t-\t0/0\t-\tno\n`,
  );

  const edited = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "project",
      "edit",
      PROJECT_KEY,
      "--summary",
      "Acceptance project",
      "--status",
      "in_progress",
      "--priority",
      "2",
      "--target",
      "2026-12-31",
      "--json",
    ]),
    "project edit",
  );
  assert(
    leg,
    edited.key === PROJECT_KEY && edited.name === "Acceptance",
    `project edit key/name was ${JSON.stringify({ key: edited.key, name: edited.name })}`,
  );
  assert(
    leg,
    edited.summary === "Acceptance project",
    `project edit summary was ${JSON.stringify(edited.summary)}`,
  );
  assert(
    leg,
    edited.status === "in_progress",
    `project edit status was ${JSON.stringify(edited.status)}`,
  );
  assert(leg, edited.priority === 2, `project edit priority was ${JSON.stringify(edited.priority)}`);
  assert(
    leg,
    edited.targetDate === "2026-12-31",
    `project edit targetDate was ${JSON.stringify(edited.targetDate)}`,
  );
  assert(
    leg,
    edited.startDate === null && edited.description === "" && edited.archivedAt === null,
    `project edit disturbed untouched fields: ${JSON.stringify({
      startDate: edited.startDate,
      description: edited.description,
      archivedAt: edited.archivedAt,
    })}`,
  );
  assert(
    leg,
    edited.progress?.total === 0,
    `project edit progress was ${JSON.stringify(edited.progress)}`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "archive", PROJECT_KEY]),
    "project archive",
    `archived project ${PROJECT_KEY}\n`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "list", "--json"]),
    "project list after archive",
    "[]\n",
  );
  const archived = readCliJson(
    leg,
    await runCli(databaseUrl, ["project", "list", "--all", "--json"]),
    "project list --all",
  );
  assert(
    leg,
    Array.isArray(archived) && archived.length === 1 && archived[0]?.key === PROJECT_KEY,
    `project list --all returned ${JSON.stringify(truncate(JSON.stringify(archived)))}`,
  );
  assert(
    leg,
    typeof archived[0]?.archivedAt === "string",
    `archived project archivedAt was ${JSON.stringify(archived[0]?.archivedAt)}`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "restore", PROJECT_KEY]),
    "project restore",
    `restored project ${PROJECT_KEY}\n`,
  );
  const restored = readCliJson(
    leg,
    await runCli(databaseUrl, ["project", "show", PROJECT_KEY, "--json"]),
    "project show after restore",
  );
  assert(
    leg,
    restored.archivedAt === null && restored.status === "in_progress",
    `project after restore was ${JSON.stringify({
      archivedAt: restored.archivedAt,
      status: restored.status,
    })}`,
  );

  // Deleting a project removes its issues, frees the key, and refuses without
  // the explicit flag.
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", "DEL", "Delete me"]),
    "project add DEL",
    "created project DEL (Delete me)\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["issue", "add", "DEL", "Doomed task"]),
    "issue add DEL",
    "created issue DEL-1 (Doomed task)\n",
  );
  const refusedDelete = await runCli(databaseUrl, ["project", "delete", "DEL"]);
  assert(
    leg,
    refusedDelete.code === 2,
    `project delete without --yes exited ${refusedDelete.code}: ${describe(refusedDelete)}`,
  );
  assert(
    leg,
    /project delete requires --yes/.test(refusedDelete.stderr),
    `project delete without --yes printed ${JSON.stringify(refusedDelete.stderr)}`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "delete", "DEL", "--yes"]),
    "project delete",
    "deleted project DEL\n",
  );
  const afterDelete = readCliJson(
    leg,
    await runCli(databaseUrl, ["project", "list", "--all", "--json"]),
    "project list --all after delete",
  );
  assert(
    leg,
    Array.isArray(afterDelete) && afterDelete.every((project) => project?.key !== "DEL"),
    `project list --all still listed DEL: ${JSON.stringify(truncate(JSON.stringify(afterDelete)))}`,
  );
  const goneIssue = await runCli(databaseUrl, ["issue", "show", "DEL-1", "--json"]);
  assert(
    leg,
    goneIssue.code === 1,
    `issue show DEL-1 after delete exited ${goneIssue.code}: ${describe(goneIssue)}`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", "DEL", "Delete me again"]),
    "project add DEL again",
    "created project DEL (Delete me again)\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "delete", "DEL", "--yes"]),
    "project delete again",
    "deleted project DEL\n",
  );

  const agent = await runCli(databaseUrl, ["agent", "add", "alpha"]);
  assert(leg, agent.code === 0, `agent add exited ${agent.code}: ${describe(agent)}`);
  assert(
    leg,
    agent.stdout.startsWith("created agent alpha\n"),
    `agent add printed ${JSON.stringify(agent.stdout)}`,
  );
  const tokenMatch = /^token: (crv_\S+)$/m.exec(agent.stdout);
  assert(
    leg,
    tokenMatch !== null,
    `agent add printed no token: ${JSON.stringify(agent.stdout)}`,
  );
  const alphaToken = tokenMatch[1];

  // CRV-15: the numbered feature plan is a first-class CLI surface. A dedicated
  // project keeps ${PROJECT_KEY} feature-free for the browser leg, which
  // asserts the overview's empty state.
  const featureProject = "FEA";
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", featureProject, "Features"]),
    "project add for features",
    `created project ${featureProject} (Features)\n`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "feature",
      "add",
      featureProject,
      "First",
      "feature",
      "--description",
      "Planned scope",
    ]),
    "feature add",
    "created feature F1 (First feature)\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["feature", "add", featureProject, "Second", "feature"]),
    "feature add second",
    "created feature F2 (Second feature)\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["feature", "list", featureProject]),
    "feature list",
    "F1\tplanned\tFirst feature\nF2\tplanned\tSecond feature\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "feature",
      "list",
      featureProject,
      "--status",
      "planned",
    ]),
    "feature list --status",
    "F1\tplanned\tFirst feature\nF2\tplanned\tSecond feature\n",
  );
  const listedFeatures = readCliJson(
    leg,
    await runCli(databaseUrl, ["feature", "list", featureProject, "--json"]),
    "feature list --json",
  );
  assert(
    leg,
    Array.isArray(listedFeatures) && listedFeatures.length === 2,
    `feature list --json returned ${JSON.stringify(truncate(JSON.stringify(listedFeatures)))}`,
  );
  assert(
    leg,
    listedFeatures[0]?.number === 1 &&
      listedFeatures[0]?.status === "planned" &&
      listedFeatures[0]?.title === "First feature" &&
      listedFeatures[0]?.description === "Planned scope" &&
      listedFeatures[0]?.projectKey === featureProject &&
      JSON.stringify(listedFeatures[0]?.allowedTransitions) ===
        JSON.stringify(["in_progress"]) &&
      listedFeatures[1]?.number === 2 &&
      listedFeatures[1]?.title === "Second feature",
    `feature list --json returned ${JSON.stringify(truncate(JSON.stringify(listedFeatures)))}`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "feature",
      "move",
      featureProject,
      "1",
      "in_progress",
    ]),
    "feature move in_progress",
    "moved F1 to in_progress\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["feature", "move", featureProject, "1", "done"]),
    "feature move done",
    "moved F1 to done\n",
  );
  expectFailure(
    leg,
    await runCli(databaseUrl, ["feature", "move", featureProject, "2", "done"]),
    "feature move planned to done",
    1,
    "illegal_transition:",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "feature",
      "list",
      featureProject,
      "--status",
      "done",
    ]),
    "feature list --status done",
    "F1\tdone\tFirst feature\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "feature",
      "list",
      featureProject,
      "--status",
      "planned",
    ]),
    "feature list --status planned after move",
    "F2\tplanned\tSecond feature\n",
  );
  expectStdout(
    leg,
    await runCli(
      databaseUrl,
      [
        "feature",
        "add",
        featureProject,
        "Agent",
        "plan",
        "--as-agent",
      ],
      alphaToken,
    ),
    "feature add --as-agent",
    "created feature F3 (Agent plan)\n",
  );
  const movedFeature = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "feature",
      "move",
      featureProject,
      "3",
      "in_progress",
      "--json",
    ]),
    "feature move --json",
  );
  assert(
    leg,
    movedFeature?.number === 3 &&
      movedFeature?.status === "in_progress" &&
      JSON.stringify(movedFeature?.allowedTransitions) ===
        JSON.stringify(["planned", "done"]),
    `feature move --json returned ${JSON.stringify(truncate(JSON.stringify(movedFeature)))}`,
  );
  expectFailure(
    leg,
    await runCli(databaseUrl, [
      "feature",
      "move",
      featureProject,
      "nope",
      "in_progress",
    ]),
    "feature move with a bad number",
    2,
    "feature number must be a positive integer",
  );
  expectFailure(
    leg,
    await runCli(databaseUrl, ["feature", "move", featureProject, "0", "done"]),
    "feature move with a zero number",
    2,
    "feature number must be a positive integer",
  );

  // CRV-53: an issue relates to at most one feature of its own project. The
  // CLI sets it on create, filters by it, and clears or changes it on edit.
  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      featureProject,
      "Feature-linked",
      "task",
      "--status",
      "backlog",
      "--feature",
      "F2",
    ]),
    "issue add --feature",
    `created issue ${featureProject}-1 (Feature-linked task)\n`,
  );
  const linkedIssue = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "show",
      `${featureProject}-1`,
      "--json",
    ]),
    "issue show with a feature",
  );
  assert(
    leg,
    linkedIssue.feature?.number === 2 &&
      linkedIssue.feature?.title === "Second feature" &&
      linkedIssue.feature?.status === "planned",
    `issue show feature returned ${JSON.stringify(truncate(JSON.stringify(linkedIssue.feature ?? null)))}`,
  );
  const featureFiltered = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "list",
      featureProject,
      "--feature",
      "F2",
      "--json",
    ]),
    "issue list --feature",
  );
  assert(
    leg,
    Array.isArray(featureFiltered) &&
      featureFiltered.length === 1 &&
      featureFiltered[0]?.key === `${featureProject}-1`,
    `issue list --feature returned ${JSON.stringify(truncate(JSON.stringify(featureFiltered)))}`,
  );
  const clearedIssue = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "edit",
      `${featureProject}-1`,
      "--feature",
      "none",
      "--json",
    ]),
    "issue edit --feature none",
  );
  assert(
    leg,
    clearedIssue.feature === undefined,
    `issue edit --feature none returned ${JSON.stringify(truncate(JSON.stringify(clearedIssue.feature ?? null)))}`,
  );
  const relinkedIssue = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "edit",
      `${featureProject}-1`,
      "--feature",
      "F1",
      "--json",
    ]),
    "issue edit --feature F1",
  );
  assert(
    leg,
    relinkedIssue.feature?.number === 1 &&
      relinkedIssue.feature?.status === "done",
    `issue edit --feature F1 returned ${JSON.stringify(truncate(JSON.stringify(relinkedIssue.feature ?? null)))}`,
  );
  const featureTimeline = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "show",
      `${featureProject}-1`,
      "--json",
    ]),
    "issue show feature events",
  );
  const featureBodies = (featureTimeline.events ?? [])
    .filter((event) => event.kind === "feature")
    .map((event) => event.body);
  assert(
    leg,
    JSON.stringify(featureBodies) ===
      JSON.stringify(["unlinked", "linked to F1"]),
    `feature events returned ${JSON.stringify(truncate(JSON.stringify(featureBodies)))}`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      PROJECT_KEY,
      "Acceptance CLI task",
      "--status",
      "todo",
    ]),
    "issue add",
    `created issue ${PROJECT_KEY}-1 (Acceptance CLI task)\n`,
  );

  // CRV-29: field edits change the issue without appending an event, labels
  // replace and clear as one sorted set, and status filtering feeds listIssues.
  const editedIssue = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "edit",
      `${PROJECT_KEY}-1`,
      "--title",
      "Acceptance CLI task edited",
      "--description",
      "Edited scope",
      "--priority",
      "2",
      "--json",
    ]),
    "issue edit",
  );
  assert(
    leg,
    editedIssue.title === "Acceptance CLI task edited" &&
      editedIssue.description === "Edited scope" &&
      editedIssue.priority === 2 &&
      editedIssue.status === "todo",
    `issue edit returned ${JSON.stringify({
      title: editedIssue.title,
      description: editedIssue.description,
      priority: editedIssue.priority,
      status: editedIssue.status,
    })}`,
  );
  const afterEdit = readCliJson(
    leg,
    await runCli(databaseUrl, ["issue", "show", `${PROJECT_KEY}-1`, "--json"]),
    "issue show after edit",
  );
  assert(
    leg,
    Array.isArray(afterEdit.events) && afterEdit.events.length === 1,
    `issue show after edit listed ${JSON.stringify(truncate(JSON.stringify(afterEdit.events)))}, expected only the created event`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "edit",
      `${PROJECT_KEY}-01`,
      "--priority",
      "2",
    ]),
    "issue edit with a padded key",
    `updated issue ${PROJECT_KEY}-1\n`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, ["issue", "list", PROJECT_KEY, "--status", "todo"]),
    "issue list --status todo",
    `${PROJECT_KEY}-1\ttodo\t2\tAcceptance CLI task edited\t-\t-\n`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "list",
      PROJECT_KEY,
      "--status",
      "backlog",
    ]),
    "issue list --status backlog",
    "",
  );
  expectFailure(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "list",
      PROJECT_KEY,
      "--status",
      "nope",
      "--json",
    ]),
    "issue list with an invalid status",
    1,
    "validation:",
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "label",
      `${PROJECT_KEY}-1`,
      "zeta",
      "bug",
    ]),
    "issue label",
    `set labels on ${PROJECT_KEY}-1: bug, zeta\n`,
  );
  const labelled = readCliJson(
    leg,
    await runCli(databaseUrl, ["issue", "show", `${PROJECT_KEY}-1`, "--json"]),
    "issue show after label",
  );
  assert(
    leg,
    JSON.stringify(labelled.labels) === JSON.stringify(["bug", "zeta"]),
    `issue show labels were ${JSON.stringify(labelled.labels)}, expected ["bug","zeta"]`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["issue", "label", `${PROJECT_KEY}-1`]),
    "issue label clear",
    `set labels on ${PROJECT_KEY}-1: -\n`,
  );
  const afterClear = readCliJson(
    leg,
    await runCli(databaseUrl, ["issue", "show", `${PROJECT_KEY}-1`, "--json"]),
    "issue show after label clear",
  );
  assert(
    leg,
    Array.isArray(afterClear.labels) && afterClear.labels.length === 0,
    `issue show labels after clear were ${JSON.stringify(afterClear.labels)}, expected []`,
  );
  const labelEvents = (afterClear.events ?? []).filter(
    (event) => event?.kind === "labels",
  );
  assert(
    leg,
    labelEvents.length === 2,
    `issue show listed ${labelEvents.length} labels events, expected 2`,
  );

  expectFailure(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "label",
      `${PROJECT_KEY}-1`,
      "x",
      "--actor",
      "agent",
      "--agent",
      "bot",
    ]),
    "issue label as an agent actor",
    1,
    "forbidden_transition:",
  );

  // CRV-3: a parent is create-only and its detail lists direct children.
  // A separate project keeps this from consuming the ${PROJECT_KEY} numbers
  // the later webhook leg pins to -2.
  const specProject = "SPC";
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", specProject, "Specs"]),
    "project add for hierarchy",
    `created project ${specProject} (Specs)\n`,
  );
  const specParent = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      specProject,
      "Acceptance spec parent",
      "--json",
    ]),
    "issue add hierarchy parent",
  );
  assert(
    leg,
    specParent.parentKey === null,
    `top-level issue parentKey was ${JSON.stringify(specParent.parentKey)}`,
  );
  const specChildTitle = "Acceptance spec child";
  const specChild = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      specProject,
      specChildTitle,
      "--parent",
      specParent.key,
      "--json",
    ]),
    "issue add hierarchy child",
  );
  assert(
    leg,
    specChild.parentKey === specParent.key,
    `child parentKey was ${JSON.stringify(specChild.parentKey)}, expected ${JSON.stringify(specParent.key)}`,
  );
  const parentShow = await runCli(databaseUrl, ["issue", "show", specParent.key]);
  assert(
    leg,
    parentShow.code === 0,
    `issue show parent exited ${parentShow.code}: ${describe(parentShow)}`,
  );
  assert(
    leg,
    parentShow.stdout.includes("children: 1"),
    `issue show parent printed no "children: 1": ${JSON.stringify(truncate(parentShow.stdout))}`,
  );
  assert(
    leg,
    parentShow.stdout.split("\n").includes(`  ${specChild.key}\tbacklog\t${specChildTitle}`),
    `issue show ${specParent.key} printed no child row for ${specChild.key}: ${JSON.stringify(truncate(parentShow.stdout))}`,
  );
  const childShow = await runCli(databaseUrl, ["issue", "show", specChild.key]);
  assert(
    leg,
    childShow.code === 0,
    `issue show child exited ${childShow.code}: ${describe(childShow)}`,
  );
  assert(
    leg,
    childShow.stdout.includes(`parent: ${specParent.key}`),
    `issue show ${specChild.key} printed no "parent: ${specParent.key}": ${JSON.stringify(truncate(childShow.stdout))}`,
  );
  assert(
    leg,
    childShow.stdout.includes("children: 0"),
    `issue show ${specChild.key} printed no "children: 0": ${JSON.stringify(truncate(childShow.stdout))}`,
  );

  // CRV-61: `issue edit --parent` reparents and clears without appending a
  // timeline event, keeps the issue in its project, and moves the child
  // between the two parents' direct-child lists in `issue show`.
  const reparentShow = async (key) =>
    readCliJson(
      leg,
      await runCli(databaseUrl, ["issue", "show", key, "--json"]),
      `issue show ${key} for reparenting`,
    );
  const reparentChildren = (shown) =>
    Array.isArray(shown?.children)
      ? shown.children.map((child) => child?.key)
      : [];
  const reparentEvents = (shown) =>
    Array.isArray(shown?.events) ? shown.events.map((event) => event?.id) : [];
  const reparentParentA = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      specProject,
      "Reparent parent A",
      "--json",
    ]),
    "issue add reparent parent A",
  );
  const reparentParentB = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      specProject,
      "Reparent parent B",
      "--json",
    ]),
    "issue add reparent parent B",
  );
  const reparentChild = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      specProject,
      "Reparent child",
      "--json",
    ]),
    "issue add reparent child",
  );
  assert(
    leg,
    reparentParentA.parentKey === null &&
      reparentParentB.parentKey === null &&
      reparentChild.parentKey === null &&
      reparentParentA.projectKey === specProject &&
      reparentParentB.projectKey === specProject &&
      reparentChild.projectKey === specProject,
    `reparent setup returned ${JSON.stringify({
      parentA: reparentParentA.parentKey,
      parentB: reparentParentB.parentKey,
      child: reparentChild.parentKey,
      projectKeys: [
        reparentParentA.projectKey,
        reparentParentB.projectKey,
        reparentChild.projectKey,
      ],
    })}`,
  );
  const reparentInitialEvents = {
    child: reparentEvents(await reparentShow(reparentChild.key)),
    parentA: reparentEvents(await reparentShow(reparentParentA.key)),
    parentB: reparentEvents(await reparentShow(reparentParentB.key)),
  };
  const reparentToA = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "edit",
      reparentChild.key,
      "--parent",
      reparentParentA.key,
      "--json",
    ]),
    "issue edit reparent to parent A",
  );
  assert(
    leg,
    reparentToA.parentKey === reparentParentA.key &&
      reparentToA.parentId === reparentParentA.id &&
      reparentToA.projectKey === specProject,
    `issue edit --parent A returned ${JSON.stringify({
      parentKey: reparentToA.parentKey,
      parentId: reparentToA.parentId,
      projectKey: reparentToA.projectKey,
    })}`,
  );
  const reparentAChildren = reparentChildren(
    await reparentShow(reparentParentA.key),
  );
  const reparentBChildren = reparentChildren(
    await reparentShow(reparentParentB.key),
  );
  const reparentChildAfterA = await reparentShow(reparentChild.key);
  assert(
    leg,
    reparentAChildren.includes(reparentChild.key) &&
      !reparentBChildren.includes(reparentChild.key),
    `after reparent to A children were A=${JSON.stringify(reparentAChildren)} B=${JSON.stringify(reparentBChildren)}, expected A to list ${reparentChild.key}`,
  );
  assert(
    leg,
    reparentChildAfterA.parentKey === reparentParentA.key &&
      reparentChildAfterA.parentId === reparentParentA.id &&
      reparentChildAfterA.projectKey === specProject &&
      JSON.stringify(reparentEvents(reparentChildAfterA)) ===
        JSON.stringify(reparentInitialEvents.child),
    `after reparent to A child show was ${JSON.stringify({
      parentKey: reparentChildAfterA.parentKey,
      parentId: reparentChildAfterA.parentId,
      projectKey: reparentChildAfterA.projectKey,
      events: reparentEvents(reparentChildAfterA),
    })}, expected parent ${reparentParentA.key} and events ${JSON.stringify(reparentInitialEvents.child)}`,
  );

  const reparentToB = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "edit",
      reparentChild.key,
      "--parent",
      reparentParentB.key,
      "--json",
    ]),
    "issue edit reparent to parent B",
  );
  assert(
    leg,
    reparentToB.parentKey === reparentParentB.key &&
      reparentToB.parentId === reparentParentB.id &&
      reparentToB.projectKey === specProject,
    `issue edit --parent B returned ${JSON.stringify({
      parentKey: reparentToB.parentKey,
      parentId: reparentToB.parentId,
      projectKey: reparentToB.projectKey,
    })}`,
  );
  const reparentAChildrenAfterMove = reparentChildren(
    await reparentShow(reparentParentA.key),
  );
  const reparentBChildrenAfterMove = reparentChildren(
    await reparentShow(reparentParentB.key),
  );
  const reparentChildAfterB = await reparentShow(reparentChild.key);
  assert(
    leg,
    !reparentAChildrenAfterMove.includes(reparentChild.key) &&
      reparentBChildrenAfterMove.includes(reparentChild.key),
    `after reparent to B children were A=${JSON.stringify(reparentAChildrenAfterMove)} B=${JSON.stringify(reparentBChildrenAfterMove)}, expected B to list ${reparentChild.key}`,
  );
  assert(
    leg,
    reparentChildAfterB.parentKey === reparentParentB.key &&
      reparentChildAfterB.parentId === reparentParentB.id &&
      reparentChildAfterB.projectKey === specProject &&
      JSON.stringify(reparentEvents(reparentChildAfterB)) ===
        JSON.stringify(reparentInitialEvents.child),
    `after reparent to B child show was ${JSON.stringify({
      parentKey: reparentChildAfterB.parentKey,
      parentId: reparentChildAfterB.parentId,
      projectKey: reparentChildAfterB.projectKey,
      events: reparentEvents(reparentChildAfterB),
    })}, expected parent ${reparentParentB.key} and events ${JSON.stringify(reparentInitialEvents.child)}`,
  );

  const reparentCleared = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "edit",
      reparentChild.key,
      "--parent",
      "none",
      "--json",
    ]),
    "issue edit clear parent",
  );
  assert(
    leg,
    reparentCleared.parentKey === null &&
      reparentCleared.parentId === null &&
      reparentCleared.projectKey === specProject,
    `issue edit --parent none returned ${JSON.stringify({
      parentKey: reparentCleared.parentKey,
      parentId: reparentCleared.parentId,
      projectKey: reparentCleared.projectKey,
    })}`,
  );
  const reparentAChildrenAfterClear = reparentChildren(
    await reparentShow(reparentParentA.key),
  );
  const reparentBChildrenAfterClear = reparentChildren(
    await reparentShow(reparentParentB.key),
  );
  const reparentChildAfterClear = await reparentShow(reparentChild.key);
  assert(
    leg,
    !reparentAChildrenAfterClear.includes(reparentChild.key) &&
      !reparentBChildrenAfterClear.includes(reparentChild.key),
    `after clearing parent children were A=${JSON.stringify(reparentAChildrenAfterClear)} B=${JSON.stringify(reparentBChildrenAfterClear)}, expected neither to list ${reparentChild.key}`,
  );
  assert(
    leg,
    reparentChildAfterClear.parentKey === null &&
      reparentChildAfterClear.parentId === null &&
      reparentChildAfterClear.projectKey === specProject,
    `after clearing parent child show was ${JSON.stringify({
      parentKey: reparentChildAfterClear.parentKey,
      parentId: reparentChildAfterClear.parentId,
      projectKey: reparentChildAfterClear.projectKey,
    })}`,
  );
  const reparentFinalChildEvents = reparentEvents(reparentChildAfterClear);
  const reparentFinalAEvents = reparentEvents(
    await reparentShow(reparentParentA.key),
  );
  const reparentFinalBEvents = reparentEvents(
    await reparentShow(reparentParentB.key),
  );
  assert(
    leg,
    JSON.stringify(reparentFinalChildEvents) ===
        JSON.stringify(reparentInitialEvents.child) &&
      JSON.stringify(reparentFinalAEvents) ===
        JSON.stringify(reparentInitialEvents.parentA) &&
      JSON.stringify(reparentFinalBEvents) ===
        JSON.stringify(reparentInitialEvents.parentB),
    `parent edits changed timelines: child=${JSON.stringify(reparentFinalChildEvents)}, A=${JSON.stringify(reparentFinalAEvents)}, B=${JSON.stringify(reparentFinalBEvents)}, expected ${JSON.stringify(reparentInitialEvents)}`,
  );

  // CRV-13: a spec is human-owned, starts in todo, and cannot reach done while
  // a direct child is unfinished.
  const realSpec = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      specProject,
      "Acceptance real spec",
      "--spec",
      "--json",
    ]),
    "issue add spec",
  );
  assert(
    leg,
    realSpec.status === "todo" && realSpec.isSpec === true,
    `spec creation returned status ${JSON.stringify(realSpec.status)} and isSpec ${JSON.stringify(realSpec.isSpec)}`,
  );
  const specTask = readCliJson(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      specProject,
      "Acceptance spec task",
      "--status",
      "todo",
      "--parent",
      realSpec.key,
      "--json",
    ]),
    "issue add spec task",
  );
  assert(
    leg,
    specTask.parentKey === realSpec.key,
    `spec task parentKey was ${JSON.stringify(specTask.parentKey)}`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["issue", "move", realSpec.key, "in_progress"]),
    "issue move spec",
    `moved ${realSpec.key} to in_progress\n`,
  );
  const guarded = await runCli(databaseUrl, ["issue", "move", realSpec.key, "done"]);
  assert(
    leg,
    guarded.code === 1 &&
      guarded.stderr.startsWith("illegal_transition: ") &&
      guarded.stderr.includes(specTask.key),
    `spec done guard exited ${guarded.code} with stderr ${JSON.stringify(truncate(guarded.stderr))}, expected illegal_transition naming ${specTask.key}`,
  );
  for (const status of ["in_progress", "in_review", "done"]) {
    expectStdout(
      leg,
      await runCli(databaseUrl, ["issue", "move", specTask.key, status]),
      "issue move spec task",
      `moved ${specTask.key} to ${status}\n`,
    );
  }
  expectStdout(
    leg,
    await runCli(databaseUrl, ["issue", "move", realSpec.key, "done"]),
    "issue move spec done",
    `moved ${realSpec.key} to done\n`,
  );

  const ready = readReady(leg, await runCli(databaseUrl, ["ready"], alphaToken));
  assert(
    leg,
    ready.rows.length === 1 && ready.rows[0].startsWith(`${PROJECT_KEY}-1\t`),
    `ready rows were ${JSON.stringify(ready.rows)}`,
  );
  assert(leg, ready.busy === "-", `ready busy line was ${JSON.stringify(ready.busy)}`);

  expectStdout(
    leg,
    await runCli(databaseUrl, ["claim"], alphaToken),
    "claim",
    `claimed ${PROJECT_KEY}-1\n`,
  );

  expectFailure(
    leg,
    await runCli(databaseUrl, ["claim"], alphaToken),
    "second claim",
    1,
    "no_ready_issue:",
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, ["review", `${PROJECT_KEY}-1`, "done"], alphaToken),
    "review",
    `submitted ${PROJECT_KEY}-1 for review\n`,
  );

  const reviewing = readReady(
    leg,
    await runCli(databaseUrl, ["ready"], alphaToken),
  );
  assert(
    leg,
    reviewing.rows.length === 0,
    `ready while in review still listed ${JSON.stringify(reviewing.rows)}`,
  );
  assert(
    leg,
    reviewing.busy === `${PROJECT_KEY}-1`,
    `ready while in review printed busy ${JSON.stringify(reviewing.busy)}`,
  );

  expectFailure(
    leg,
    await runCli(databaseUrl, ["claim"], alphaToken),
    "claim while in review",
    1,
    "no_ready_issue:",
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, [`issue`, `move`, `${PROJECT_KEY}-1`, "done"]),
    "issue move",
    `moved ${PROJECT_KEY}-1 to done\n`,
  );

  const done = readReady(leg, await runCli(databaseUrl, ["ready"], alphaToken));
  assert(leg, done.rows.length === 0, `ready after done listed ${JSON.stringify(done.rows)}`);
  assert(leg, done.busy === "-", `ready after done printed busy ${JSON.stringify(done.busy)}`);

  expectFailure(
    leg,
    await runCli(databaseUrl, ["claim"], alphaToken),
    "claim with nothing ready",
    1,
    "no_ready_issue:",
  );

  // CRV-27: the claim fence allows one active issue per agent PER PROJECT, so a
  // fresh agent can hold one claim in each of two projects and no second claim
  // in either.
  const gamma = await runCli(databaseUrl, ["agent", "add", "gamma"]);
  assert(leg, gamma.code === 0, `agent add gamma exited ${gamma.code}: ${describe(gamma)}`);
  assert(
    leg,
    gamma.stdout.startsWith("created agent gamma\n"),
    `agent add gamma printed ${JSON.stringify(gamma.stdout)}`,
  );
  const gammaMatch = /^token: (crv_\S+)$/m.exec(gamma.stdout);
  assert(
    leg,
    gammaMatch !== null,
    `agent add gamma printed no token: ${JSON.stringify(gamma.stdout)}`,
  );
  const gammaToken = gammaMatch[1];

  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", "PRA", "Fence A"]),
    "project add PRA",
    "created project PRA (Fence A)\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", "PRB", "Fence B"]),
    "project add PRB",
    "created project PRB (Fence B)\n",
  );
  for (const [project, title, key] of [
    ["PRA", "Fence A first", "PRA-1"],
    ["PRA", "Fence A second", "PRA-2"],
    ["PRB", "Fence B first", "PRB-1"],
    ["PRB", "Fence B second", "PRB-2"],
  ]) {
    expectStdout(
      leg,
      await runCli(databaseUrl, ["issue", "add", project, title, "--status", "todo"]),
      `issue add ${key}`,
      `created issue ${key} (${title})\n`,
    );
  }

  expectStdout(
    leg,
    await runCli(databaseUrl, ["claim", "PRA"], gammaToken),
    "claim PRA",
    "claimed PRA-1\n",
  );
  expectFailure(
    leg,
    await runCli(databaseUrl, ["claim", "PRA"], gammaToken),
    "second claim in PRA",
    1,
    `agent_busy: agent "gamma" already holds issue "PRA-1"`,
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["claim"], gammaToken),
    "claim with no project",
    "claimed PRB-1\n",
  );

  const bothBusy = readCliJson(
    leg,
    await runCli(databaseUrl, ["ready", "--json"], gammaToken),
    "ready --json",
  );
  assert(
    leg,
    JSON.stringify(bothBusy.busy) === JSON.stringify(["PRA-1", "PRB-1"]),
    `ready --json busy was ${JSON.stringify(bothBusy.busy)}`,
  );
  const bothBusyText = readReady(leg, await runCli(databaseUrl, ["ready"], gammaToken));
  assert(
    leg,
    bothBusyText.busy === "PRA-1, PRB-1",
    `ready busy line was ${JSON.stringify(bothBusyText.busy)}`,
  );

  const busyA = readCliJson(
    leg,
    await runCli(databaseUrl, ["ready", "--json", "PRA"], gammaToken),
    "ready --json PRA",
  );
  assert(
    leg,
    JSON.stringify(busyA.busy) === JSON.stringify(["PRA-1"]),
    `ready --json PRA busy was ${JSON.stringify(busyA.busy)}`,
  );
  const busyB = readCliJson(
    leg,
    await runCli(databaseUrl, ["ready", "--json", "PRB"], gammaToken),
    "ready --json PRB",
  );
  assert(
    leg,
    JSON.stringify(busyB.busy) === JSON.stringify(["PRB-1"]),
    `ready --json PRB busy was ${JSON.stringify(busyB.busy)}`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, ["release", "PRA-1"], gammaToken),
    "release PRA-1",
    "released PRA-1\n",
  );
  const releasedA = readReady(leg, await runCli(databaseUrl, ["ready", "PRA"], gammaToken));
  assert(
    leg,
    releasedA.busy === "-",
    `ready PRA busy after release was ${JSON.stringify(releasedA.busy)}`,
  );
  const releasedB = readReady(leg, await runCli(databaseUrl, ["ready", "PRB"], gammaToken));
  assert(
    leg,
    releasedB.busy === "PRB-1",
    `ready PRB busy after release was ${JSON.stringify(releasedB.busy)}`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "move",
      "PRA-2",
      "in_progress",
      "--actor",
      "agent",
      "--agent",
      "gamma",
    ]),
    "issue move PRA-2",
    "moved PRA-2 to in_progress\n",
  );
  const blockedB = await runCli(databaseUrl, [
    "issue",
    "move",
    "PRB-2",
    "in_progress",
    "--actor",
    "agent",
    "--agent",
    "gamma",
  ]);
  assert(
    leg,
    blockedB.code === 1,
    `issue move PRB-2 exited ${blockedB.code}: ${describe(blockedB)}`,
  );
  assert(
    leg,
    blockedB.stderr.startsWith("agent_busy: ") && blockedB.stderr.includes('"PRB-1"'),
    `issue move PRB-2 stderr was ${JSON.stringify(truncate(blockedB.stderr))}, expected agent_busy naming PRB-1`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, ["release", "PRA-2"], gammaToken),
    "release PRA-2",
    "released PRA-2\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["release", "PRB-1"], gammaToken),
    "release PRB-1",
    "released PRB-1\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "archive", "PRA"]),
    "project archive PRA",
    "archived project PRA\n",
  );
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "archive", "PRB"]),
    "project archive PRB",
    "archived project PRB\n",
  );

  return alphaToken;
}

async function mcpLeg(databaseUrl, alphaToken) {
  const leg = "mcp";
  /** MCP over stdio is the Rust CLI's `mcp` subcommand since CRV-45. */
  const mcpBin =
    process.env.CURVED_MCP_BIN?.trim() ||
    process.env.CURVED_CLI_BIN?.trim() ||
    resolve(ROOT, "target", "release", "curved");
  const child = supervise(
    spawn(mcpBin, ["mcp"], {
      cwd: ROOT,
      env: {
        ...process.env,
        DATABASE_URL: databaseUrl,
        CURVED_AGENT_TOKEN: alphaToken,
        CURVED_UI_TOKEN: "",
      },
      stdio: ["pipe", "pipe", "pipe"],
    }),
    false,
  );

  const messages = [];
  const invalid = [];
  let stderr = "";
  let buffered = "";
  let toolsFound = null;
  const toolsListed = Promise.withResolvers();
  const pending = new Map();

  function handleLine(line) {
    const trimmed = line.trim();
    if (trimmed === "") {
      return;
    }
    let parsed;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      invalid.push(line);
      return;
    }
    messages.push(parsed);
    if (parsed !== null && typeof parsed === "object" && parsed.id === 2) {
      toolsFound = parsed;
      toolsListed.resolve();
    }
    if (
      parsed !== null &&
      typeof parsed === "object" &&
      typeof parsed.id === "number" &&
      pending.has(parsed.id)
    ) {
      pending.get(parsed.id)(parsed);
      pending.delete(parsed.id);
    }
  }

  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    buffered += chunk;
    let index;
    while ((index = buffered.indexOf("\n")) !== -1) {
      handleLine(buffered.slice(0, index));
      buffered = buffered.slice(index + 1);
    }
  });
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    process.stderr.write(chunk);
    stderr += chunk;
    if (stderr.length > 20_000) {
      stderr = stderr.slice(-20_000);
    }
  });
  const closed = new Promise((done) => {
    child.once("close", (code, signal) => {
      if (toolsFound === null) {
        toolsListed.reject(
          new AcceptanceFailure(
            leg,
            `mcp exited before answering tools/list (code ${code}, signal ${signal})`,
          ),
        );
      }
      done({ code, signal });
    });
    child.once("error", (error) => {
      if (toolsFound === null) {
        toolsListed.reject(
          new AcceptanceFailure(leg, `could not start mcp: ${error.message}`),
        );
      }
      done({ code: null, signal: null, error });
    });
  });
  child.stdin.on("error", () => {
    // The server may close stdin first; the exit code is what matters.
  });

  child.stdin.write(
    `${JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {
        protocolVersion: "2025-06-18",
        capabilities: {},
        clientInfo: { name: "curved-acceptance", version: "0.0.0" },
      },
    })}\n`,
  );
  child.stdin.write(
    `${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`,
  );
  child.stdin.write(
    `${JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list" })}\n`,
  );

  try {
    await withTimeout(toolsListed.promise, MCP_RESPONSE_TIMEOUT_MS, leg, "tools/list response");
  } catch (error) {
    throw new AcceptanceFailure(
      leg,
      `${error.message}${stderr.trim() === "" ? "" : ` (stderr: ${truncate(stderr)})`}`,
    );
  }

  assert(
    leg,
    messages.length > 0 && invalid.length === 0,
    `stdout had ${invalid.length} non-JSON line(s): ${JSON.stringify(truncate(invalid.join(" | ")))}`,
  );
  const notJsonRpc = messages.filter(
    (message) => message === null || typeof message !== "object" || message.jsonrpc !== "2.0",
  );
  assert(
    leg,
    notJsonRpc.length === 0,
    `${notJsonRpc.length} message(s) were not JSON-RPC 2.0: ${JSON.stringify(truncate(JSON.stringify(notJsonRpc)))}`,
  );
  const tools = toolsFound?.result?.tools;
  assert(leg, Array.isArray(tools), `tools/list returned ${JSON.stringify(truncate(JSON.stringify(toolsFound)))}`);
  const names = tools.map((tool) => tool?.name);
  assert(
    leg,
    names.length === EXPECTED_MCP_TOOLS.length,
    `tools/list returned ${names.length} tools, expected ${EXPECTED_MCP_TOOLS.length}`,
  );
  assert(
    leg,
    JSON.stringify(names.slice().sort()) === JSON.stringify(EXPECTED_MCP_TOOLS.slice().sort()),
    `tools/list names were ${JSON.stringify(names)}`,
  );

  function callTool(id, name, args) {
    const deferred = Promise.withResolvers();
    pending.set(id, deferred.resolve);
    child.stdin.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id,
        method: "tools/call",
        params: { name, arguments: args },
      })}\n`,
    );
    return withTimeout(
      deferred.promise,
      MCP_RESPONSE_TIMEOUT_MS,
      leg,
      `${name} response`,
    );
  }

  function toolPayload(response, name) {
    const text = response?.result?.content?.[0]?.text;
    assert(
      leg,
      response?.result?.isError !== true,
      `${name} failed: ${JSON.stringify(truncate(String(text ?? "")))}`,
    );
    assert(
      leg,
      typeof text === "string",
      `${name} returned no text content: ${JSON.stringify(truncate(JSON.stringify(response)))}`,
    );
    try {
      return JSON.parse(text);
    } catch {
      throw new AcceptanceFailure(
        leg,
        `${name} returned non-JSON text ${JSON.stringify(truncate(text))}`,
      );
    }
  }

  // CRV-3: create a parent through the tool, then attach a child to it. The
  // dedicated project keeps ${PROJECT_KEY} numbering for the webhook leg.
  const mcpProject = "MCP";
  expectStdout(
    leg,
    await runCli(databaseUrl, ["project", "add", mcpProject, "Mcp acceptance"]),
    "project add for mcp hierarchy",
    `created project ${mcpProject} (Mcp acceptance)\n`,
  );
  const mcpParent = toolPayload(
    await callTool(3, "create_issue", {
      project: mcpProject,
      title: "MCP hierarchy parent",
    }),
    "create_issue parent",
  );
  assert(
    leg,
    typeof mcpParent?.key === "string" && mcpParent.key.startsWith(`${mcpProject}-`),
    `create_issue parent returned ${JSON.stringify(truncate(JSON.stringify(mcpParent)))}`,
  );
  const mcpChild = toolPayload(
    await callTool(4, "create_issue", {
      project: mcpProject,
      title: "MCP hierarchy child",
      parent: mcpParent.key,
    }),
    "create_issue child",
  );
  assert(
    leg,
    mcpChild?.parentKey === mcpParent.key,
    `create_issue child parentKey was ${JSON.stringify(mcpChild?.parentKey)}, expected ${JSON.stringify(mcpParent.key)}`,
  );
  const mcpParentTimeline = toolPayload(
    await callTool(5, "get_issue", { key: mcpParent.key }),
    "get_issue parent",
  );
  const mcpChildKeys = Array.isArray(mcpParentTimeline?.children)
    ? mcpParentTimeline.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    mcpChildKeys.includes(mcpChild.key),
    `get_issue parent children were ${JSON.stringify(mcpChildKeys)}, expected ${mcpChild.key}`,
  );

  // CRV-15: an agent extends and reads a project's plan without touching its
  // issues. Human-only move_feature is advertised by tools/list but rejects an
  // agent credential.
  const mcpFeature = toolPayload(
    await callTool(6, "create_feature", {
      project: mcpProject,
      title: "MCP planned feature",
      description: "Added through the feature tool",
    }),
    "create_feature",
  );
  assert(
    leg,
    mcpFeature?.projectKey === mcpProject &&
      mcpFeature?.number === 1 &&
      mcpFeature?.status === "planned" &&
      mcpFeature?.description === "Added through the feature tool" &&
      JSON.stringify(mcpFeature?.allowedTransitions) ===
        JSON.stringify(["in_progress"]),
    `create_feature returned ${JSON.stringify(truncate(JSON.stringify(mcpFeature)))}`,
  );
  const mcpFeatures = toolPayload(
    await callTool(7, "list_features", {
      project: mcpProject,
      status: "planned",
    }),
    "list_features",
  );
  const mcpFeatureNumbers = Array.isArray(mcpFeatures?.features)
    ? mcpFeatures.features.map((feature) => feature?.number)
    : [];
  assert(
    leg,
    JSON.stringify(mcpFeatureNumbers) === JSON.stringify([1]),
    `list_features returned ${JSON.stringify(truncate(JSON.stringify(mcpFeatures)))}`,
  );

  // CRV-26: blocking relations are agent-manageable over MCP. Both mutations
  // return the blocked issue, the add is idempotent, and the event body names
  // the agent behind CURVED_AGENT_TOKEN. This leg authenticates with the token
  // cliLeg minted for agent "alpha".
  const mcpAgent = "alpha";
  function relationEventBody(event) {
    try {
      return JSON.parse(event?.body ?? "null");
    } catch {
      return null;
    }
  }
  const mcpRelation = toolPayload(
    await callTool(8, "add_relation", {
      blocked: mcpChild.key,
      blocking: mcpParent.key,
    }),
    "add_relation",
  );
  assert(
    leg,
    Array.isArray(mcpRelation?.relations?.blockedBy) &&
      mcpRelation.relations.blockedBy.includes(mcpParent.key),
    `add_relation returned blockedBy ${JSON.stringify(mcpRelation?.relations?.blockedBy ?? null)}`,
  );
  const mcpChildAdded = toolPayload(
    await callTool(9, "get_issue", { key: mcpChild.key }),
    "get_issue child after add_relation",
  );
  const mcpAddedRelations = Array.isArray(mcpChildAdded?.events)
    ? mcpChildAdded.events.filter((event) => event?.kind === "relation")
    : [];
  assert(
    leg,
    mcpAddedRelations.length === 1 && mcpAddedRelations[0]?.actorType === "agent",
    `get_issue child relation events were ${JSON.stringify(truncate(JSON.stringify(mcpAddedRelations)))}`,
  );
  const mcpAddedBody = relationEventBody(mcpAddedRelations[0]);
  assert(
    leg,
    mcpAddedBody?.blocking === mcpParent.key &&
      mcpAddedBody?.blocked === mcpChild.key &&
      mcpAddedBody?.agent === mcpAgent,
    `add_relation event body was ${JSON.stringify(truncate(JSON.stringify(mcpAddedBody)))}`,
  );
  const mcpRelationAgain = toolPayload(
    await callTool(10, "add_relation", {
      blocked: mcpChild.key,
      blocking: mcpParent.key,
    }),
    "add_relation repeat",
  );
  assert(
    leg,
    Array.isArray(mcpRelationAgain?.relations?.blockedBy) &&
      mcpRelationAgain.relations.blockedBy.includes(mcpParent.key),
    `repeated add_relation returned blockedBy ${JSON.stringify(mcpRelationAgain?.relations?.blockedBy ?? null)}`,
  );
  const mcpChildRepeated = toolPayload(
    await callTool(11, "get_issue", { key: mcpChild.key }),
    "get_issue child after repeated add_relation",
  );
  const mcpRepeatedRelations = Array.isArray(mcpChildRepeated?.events)
    ? mcpChildRepeated.events.filter((event) => event?.kind === "relation")
    : [];
  assert(
    leg,
    mcpRepeatedRelations.length === 1,
    `repeated add_relation wrote ${mcpRepeatedRelations.length} relation events, expected 1`,
  );
  const mcpRelationRemoved = toolPayload(
    await callTool(12, "remove_relation", {
      blocked: mcpChild.key,
      blocking: mcpParent.key,
    }),
    "remove_relation",
  );
  assert(
    leg,
    Array.isArray(mcpRelationRemoved?.relations?.blockedBy) &&
      mcpRelationRemoved.relations.blockedBy.length === 0,
    `remove_relation returned blockedBy ${JSON.stringify(mcpRelationRemoved?.relations?.blockedBy ?? null)}`,
  );
  const mcpChildRemoved = toolPayload(
    await callTool(13, "get_issue", { key: mcpChild.key }),
    "get_issue child after remove_relation",
  );
  const mcpRemovedRelations = Array.isArray(mcpChildRemoved?.events)
    ? mcpChildRemoved.events.filter((event) => event?.kind === "relation")
    : [];
  assert(
    leg,
    mcpRemovedRelations.length === 2,
    `get_issue child listed ${mcpRemovedRelations.length} relation events after removal, expected 2`,
  );
  const mcpRemovalBody = relationEventBody(mcpRemovedRelations[1]);
  assert(
    leg,
    mcpRemovalBody?.removed === true &&
      mcpRemovalBody?.blocking === mcpParent.key &&
      mcpRemovalBody?.blocked === mcpChild.key &&
      mcpRemovalBody?.agent === mcpAgent,
    `remove_relation event body was ${JSON.stringify(truncate(JSON.stringify(mcpRemovalBody)))}`,
  );

  // The stdio surface now shares its tools with the human operator, but this
  // leg holds only the agent token: get_me names alpha and human-only
  // move_feature is denied with the actor error.
  const mcpMe = toolPayload(
    await callTool(14, "get_me", {}),
    "get_me",
  );
  assert(
    leg,
    mcpMe?.actor?.type === "agent" && mcpMe?.actor?.name === mcpAgent,
    `get_me returned ${JSON.stringify(truncate(JSON.stringify(mcpMe)))}`,
  );
  const mcpMoveForbidden = await callTool(15, "move_feature", {
    project: mcpProject,
    number: 1,
    status: "in_progress",
  });
  const mcpMoveForbiddenText = mcpMoveForbidden?.result?.content?.[0]?.text;
  assert(
    leg,
    mcpMoveForbidden?.result?.isError === true &&
      mcpMoveForbiddenText === "forbidden_transition: this action is restricted to humans",
    `move_feature as agent returned ${JSON.stringify(truncate(JSON.stringify(mcpMoveForbidden)))}`,
  );

  child.stdin.end();
  let exit;
  try {
    exit = await withTimeout(closed, MCP_EXIT_TIMEOUT_MS, leg, "mcp stdio exit");
  } catch (error) {
    throw new AcceptanceFailure(
      leg,
      `${error.message}${stderr.trim() === "" ? "" : ` (stderr: ${truncate(stderr)})`}`,
    );
  }
  assert(
    leg,
    exit.code === 0,
    `mcp exited ${exit.code}${exit.signal === null ? "" : ` (signal ${exit.signal})`}${stderr.trim() === "" ? "" : `: ${truncate(stderr)}`}`,
  );

  // CRV-61: a stdio session holding a UI token authenticates as the human
  // operator. Reparent the existing MCP child onto a second parent, move both
  // parents' `children` lists, then clear it again. JSON-RPC ids continue after
  // the agent session's calls so every request in this leg is unique.
  const humanUiToken = "acceptance-mcp-human-ui";
  const human = supervise(
    spawn(mcpBin, ["mcp"], {
      cwd: ROOT,
      env: {
        ...process.env,
        DATABASE_URL: databaseUrl,
        CURVED_AGENT_TOKEN: "",
        CURVED_UI_TOKEN: humanUiToken,
      },
      stdio: ["pipe", "pipe", "pipe"],
    }),
    false,
  );
  const humanPending = new Map();
  const humanInvalid = [];
  let humanBuffered = "";
  let humanStderr = "";
  human.stdout.setEncoding("utf8");
  human.stdout.on("data", (chunk) => {
    humanBuffered += chunk;
    let index;
    while ((index = humanBuffered.indexOf("\n")) !== -1) {
      const line = humanBuffered.slice(0, index).trim();
      humanBuffered = humanBuffered.slice(index + 1);
      if (line === "") {
        continue;
      }
      let parsed;
      try {
        parsed = JSON.parse(line);
      } catch {
        humanInvalid.push(line);
        continue;
      }
      if (
        parsed !== null &&
        typeof parsed === "object" &&
        typeof parsed.id === "number" &&
        humanPending.has(parsed.id)
      ) {
        humanPending.get(parsed.id)(parsed);
        humanPending.delete(parsed.id);
      }
    }
  });
  human.stderr.setEncoding("utf8");
  human.stderr.on("data", (chunk) => {
    process.stderr.write(chunk);
    humanStderr += chunk;
    if (humanStderr.length > 20_000) {
      humanStderr = humanStderr.slice(-20_000);
    }
  });
  human.stdin.on("error", () => {
    // The server may close stdin first; the exit code is what matters.
  });
  const humanClosed = new Promise((done) => {
    human.once("close", (code, signal) => done({ code, signal }));
    human.once("error", (error) => done({ code: null, signal: null, error }));
  });
  const humanRequest = (id, method, params) => {
    const deferred = Promise.withResolvers();
    humanPending.set(id, deferred.resolve);
    human.stdin.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id,
        method,
        params,
      })}\n`,
    );
    return withTimeout(
      deferred.promise,
      MCP_RESPONSE_TIMEOUT_MS,
      leg,
      `human ${method} response`,
    );
  };
  const humanTool = (id, name, args) =>
    humanRequest(id, "tools/call", { name, arguments: args });

  const mcpHumanInit = await humanRequest(16, "initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "curved-acceptance-human", version: "0.0.0" },
  });
  assert(
    leg,
    mcpHumanInit?.result?.serverInfo?.name === "curved",
    `human initialize returned ${JSON.stringify(truncate(JSON.stringify(mcpHumanInit)))}`,
  );
  human.stdin.write(
    `${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`,
  );

  const mcpSecondParent = toolPayload(
    await humanTool(17, "create_issue", {
      project: mcpProject,
      title: "MCP second hierarchy parent",
    }),
    "create_issue second parent",
  );
  assert(
    leg,
    typeof mcpSecondParent?.key === "string" &&
      mcpSecondParent.key.startsWith(`${mcpProject}-`) &&
      Number.isInteger(mcpSecondParent?.id),
    `create_issue second parent returned ${JSON.stringify(truncate(JSON.stringify(mcpSecondParent)))}`,
  );
  const mcpReparented = toolPayload(
    await humanTool(18, "update_issue", {
      key: mcpChild.key,
      parent: mcpSecondParent.key,
    }),
    "update_issue reparent",
  );
  assert(
    leg,
    mcpReparented?.key === mcpChild.key &&
      mcpReparented?.parentKey === mcpSecondParent.key &&
      mcpReparented?.parentId === mcpSecondParent.id &&
      mcpReparented?.projectKey === mcpProject,
    `update_issue reparent returned ${JSON.stringify({
      key: mcpReparented?.key,
      parentKey: mcpReparented?.parentKey,
      parentId: mcpReparented?.parentId,
      projectKey: mcpReparented?.projectKey,
    })}, expected parent ${mcpSecondParent.key}`,
  );
  const mcpOldParentAfterReparent = toolPayload(
    await humanTool(19, "get_issue", { key: mcpParent.key }),
    "get_issue old parent after reparent",
  );
  const mcpOldChildrenAfterReparent = Array.isArray(
    mcpOldParentAfterReparent?.children,
  )
    ? mcpOldParentAfterReparent.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    !mcpOldChildrenAfterReparent.includes(mcpChild.key),
    `get_issue old parent after reparent listed children ${JSON.stringify(mcpOldChildrenAfterReparent)}, expected it to omit ${mcpChild.key}`,
  );
  const mcpNewParentAfterReparent = toolPayload(
    await humanTool(20, "get_issue", { key: mcpSecondParent.key }),
    "get_issue new parent after reparent",
  );
  const mcpNewChildrenAfterReparent = Array.isArray(
    mcpNewParentAfterReparent?.children,
  )
    ? mcpNewParentAfterReparent.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    mcpNewChildrenAfterReparent.includes(mcpChild.key),
    `get_issue new parent after reparent listed children ${JSON.stringify(mcpNewChildrenAfterReparent)}, expected it to include ${mcpChild.key}`,
  );
  const mcpParentCleared = toolPayload(
    await humanTool(21, "update_issue", {
      key: mcpChild.key,
      parent: null,
    }),
    "update_issue clear parent",
  );
  assert(
    leg,
    mcpParentCleared?.key === mcpChild.key &&
      mcpParentCleared?.parentKey === null &&
      mcpParentCleared?.parentId === null &&
      mcpParentCleared?.projectKey === mcpProject,
    `update_issue clear parent returned ${JSON.stringify({
      key: mcpParentCleared?.key,
      parentKey: mcpParentCleared?.parentKey,
      parentId: mcpParentCleared?.parentId,
      projectKey: mcpParentCleared?.projectKey,
    })}`,
  );
  const mcpFormerParentAfterClear = toolPayload(
    await humanTool(22, "get_issue", { key: mcpSecondParent.key }),
    "get_issue former parent after clear",
  );
  const mcpFormerChildrenAfterClear = Array.isArray(
    mcpFormerParentAfterClear?.children,
  )
    ? mcpFormerParentAfterClear.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    !mcpFormerChildrenAfterClear.includes(mcpChild.key),
    `get_issue former parent after clear listed children ${JSON.stringify(mcpFormerChildrenAfterClear)}, expected it to omit ${mcpChild.key}`,
  );
  const mcpChildAfterClear = toolPayload(
    await humanTool(23, "get_issue", { key: mcpChild.key }),
    "get_issue child after clear",
  );
  assert(
    leg,
    mcpChildAfterClear?.issue?.key === mcpChild.key &&
      mcpChildAfterClear?.issue?.parentKey === null &&
      mcpChildAfterClear?.issue?.parentId === null &&
      mcpChildAfterClear?.issue?.projectKey === mcpProject,
    `get_issue child after clear returned ${JSON.stringify({
      key: mcpChildAfterClear?.issue?.key,
      parentKey: mcpChildAfterClear?.issue?.parentKey,
      parentId: mcpChildAfterClear?.issue?.parentId,
      projectKey: mcpChildAfterClear?.issue?.projectKey,
    })}`,
  );

  human.stdin.end();
  let humanExit;
  try {
    humanExit = await withTimeout(
      humanClosed,
      MCP_EXIT_TIMEOUT_MS,
      leg,
      "human mcp stdio exit",
    );
  } catch (error) {
    throw new AcceptanceFailure(
      leg,
      `${error.message}${humanStderr.trim() === "" ? "" : ` (stderr: ${truncate(humanStderr)})`}`,
    );
  }
  assert(
    leg,
    humanInvalid.length === 0,
    `human mcp stdout had ${humanInvalid.length} non-JSON line(s): ${JSON.stringify(truncate(humanInvalid.join(" | ")))}`,
  );
  assert(
    leg,
    humanExit.code === 0,
    `human mcp exited ${humanExit.code}${humanExit.signal === null ? "" : ` (signal: ${humanExit.signal})`}${humanStderr.trim() === "" ? "" : `: ${truncate(humanStderr)}`}`,
  );
}

async function findFreePort() {
  const probe = createServer();
  await new Promise((resolvePromise, rejectPromise) => {
    probe.once("error", rejectPromise);
    probe.listen(0, "127.0.0.1", resolvePromise);
  });
  const address = probe.address();
  const port = typeof address === "object" && address !== null ? address.port : 0;
  await new Promise((resolvePromise) => probe.close(resolvePromise));
  if (port === 0) {
    throw new Error("could not reserve a free port");
  }
  return port;
}

/** Reserves `count` distinct loopback ports; each probe closes before return. */
async function findFreePorts(count) {
  const ports = new Set();
  while (ports.size < count) {
    ports.add(await findFreePort());
  }
  return [...ports];
}

/** One child's captured output, for a failure message. */
function describeChildLog(logs) {
  const parts = [];
  const stderr = logs.stderr.trim();
  if (stderr !== "") {
    parts.push(`stderr ${JSON.stringify(truncate(stderr))}`);
  }
  const stdout = logs.stdout.trim();
  if (stdout !== "") {
    parts.push(`stdout ${JSON.stringify(truncate(stdout))}`);
  }
  return parts.length === 0 ? "" : ` (${parts.join("; ")})`;
}

/**
 * Spawns one supervised child and retains its stdout for the request-log
 * assertions.
 * With a `readyLine`, `ready` resolves once a whole stdout line equals it;
 * `exited` always settles on close so a caller can race the startup wait.
 */
function startLoggedProcess({
  bin,
  args,
  env,
  leg,
  label,
  readyLine = null,
}) {
  const child = supervise(
    spawn(bin, args, {
      cwd: ROOT,
      env,
      stdio: ["ignore", "pipe", "pipe"],
      detached: true,
    }),
    true,
  );
  const logs = { stdout: "", stderr: "" };
  const ready = Promise.withResolvers();
  const exited = Promise.withResolvers();
  let readySettled = readyLine === null;
  let pending = "";
  const timer =
    readyLine === null
      ? null
      : setTimeout(() => {
          if (readySettled) {
            return;
          }
          readySettled = true;
          ready.reject(
            new AcceptanceFailure(
              leg,
              `${label} did not print ${JSON.stringify(readyLine)} within ${SERVER_READY_TIMEOUT_MS}ms${describeChildLog(logs)}`,
            ),
          );
        }, SERVER_READY_TIMEOUT_MS);

  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    logs.stdout += chunk;
    if (logs.stdout.length > LOG_RETAIN_LIMIT) {
      logs.stdout = logs.stdout.slice(-LOG_RETAIN_LIMIT);
    }
    if (readyLine === null || readySettled) {
      return;
    }
    pending += chunk;
    let newline;
    while ((newline = pending.indexOf("\n")) !== -1) {
      const line = pending.slice(0, newline);
      pending = pending.slice(newline + 1);
      if (line === readyLine) {
        readySettled = true;
        clearTimeout(timer);
        ready.resolve();
        return;
      }
    }
  });
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    process.stderr.write(chunk);
    logs.stderr += chunk;
    if (logs.stderr.length > 20_000) {
      logs.stderr = logs.stderr.slice(-20_000);
    }
  });
  child.once("error", (error) => {
    clearTimeout(timer);
    if (!readySettled) {
      readySettled = true;
      ready.reject(
        new AcceptanceFailure(leg, `could not start ${label}: ${error.message}`),
      );
    }
    exited.resolve({ code: null, signal: null });
  });
  child.once("close", (code, signal) => {
    clearTimeout(timer);
    if (!readySettled) {
      readySettled = true;
      ready.reject(
        new AcceptanceFailure(
          leg,
          `${label} exited before it was ready (code ${code}, signal ${signal})${describeChildLog(logs)}`,
        ),
      );
    }
    exited.resolve({ code, signal });
  });

  return {
    child,
    logs,
    ready: readyLine === null ? null : ready.promise,
    exited: exited.promise,
  };
}

/**
 * Waits until Caddy routes `GET /api/projects` as 401 without a bearer and 200
 * with one, which proves the edge reaches a live app through routes.caddy.
 */
async function waitForCaddyReady(url, bearer, leg, logs) {
  const deadline = performance.now() + SERVER_READY_TIMEOUT_MS;
  let problem = "no response";
  while (performance.now() < deadline) {
    try {
      const anonymous = await fetch(`${url}/api/projects`, {
        signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
      });
      await anonymous.text();
      if (anonymous.status !== 401) {
        problem = `GET /api/projects returned ${anonymous.status} without a bearer`;
      } else {
        const authorized = await fetch(`${url}/api/projects`, {
          headers: bearer,
          signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
        });
        await authorized.text();
        if (authorized.status === 200) {
          return;
        }
        problem = `GET /api/projects returned ${authorized.status} with the acceptance bearer`;
      }
    } catch (error) {
      problem = error instanceof Error ? error.message : String(error);
    }
    await delay(100);
  }
  throw new AcceptanceFailure(
    leg,
    `caddy did not serve GET /api/projects as 401 then 200 within ${SERVER_READY_TIMEOUT_MS}ms: ${problem}${describeChildLog(logs)}`,
  );
}

/** Waits for a retained log to contain `expected`; a request line lands after its response finishes. */
async function waitForLogText(read, expected, leg, label) {
  const deadline = performance.now() + LOG_WAIT_TIMEOUT_MS;
  while (performance.now() < deadline) {
    if (read().includes(expected)) {
      return;
    }
    await delay(25);
  }
  throw new AcceptanceFailure(
    leg,
    `${label} did not log ${JSON.stringify(expected)} within ${LOG_WAIT_TIMEOUT_MS}ms`,
  );
}

/** Proves a request line landed in the app's retained request log. */
async function assertAppOwner(leg, expected, logs) {
  await waitForLogText(logs.app, expected, leg, "the app");
}

/** A SIGKILLed `docker run` client leaves its container behind; force it gone. */
function removeCaddyContainer(name) {
  return new Promise((done) => {
    const child = spawn("docker", ["rm", "--force", name], { stdio: "ignore" });
    // The child stays referenced so the event loop cannot empty before it
    // closes; a wedged daemon is killed by the guard instead of wedging
    // acceptance shutdown, and that guard timer stays referenced too.
    const guard = setTimeout(() => {
      child.kill("SIGKILL");
      done();
    }, STOP_GRACE_MS);
    const finish = () => {
      clearTimeout(guard);
      done();
    };
    child.once("error", finish);
    child.once("close", finish);
  });
}

/**
 * Starts the acceptance stack: one `curved serve` process behind the pinned
 * Caddy image, sharing one throwaway database, one UI token, and one WebAuthn
 * origin (the Caddy port). Every HTTP leg enters through Caddy, so the gate
 * exercises the deployed routing: deploy/routes.caddy forwards every path to
 * the one app through `APP_UPSTREAM`.
 */
async function startStack(databaseUrl) {
  const leg = "server";
  if (!existsSync(ROUTES_SNIPPET)) {
    throw new AcceptanceFailure(leg, `${ROUTES_SNIPPET} is missing`);
  }
  const [appPort, caddyPort] = await findFreePorts(2);
  const uiToken = `ui_${randomBytes(18).toString("base64url")}`;
  const webhookSecret = `whsec_${randomBytes(18).toString("base64url")}`;
  const sharedEnv = {
    ...process.env,
    DATABASE_URL: databaseUrl,
    CURVED_UI_TOKEN: uiToken,
    GITHUB_WEBHOOK_SECRET: webhookSecret,
    // Every leg and the browser share the Caddy origin, so WebAuthn keeps
    // `localhost` as its relying-party id and the cookies stay plain HTTP.
    CURVED_WEBAUTHN_ORIGINS: `http://localhost:${caddyPort}`,
    CURVED_WEBAUTHN_RP_ID: "localhost",
    COOKIE_SECURE: "0",
    // Gated per-request `<METHOD> <path> <status>` line on the app's stdout.
    CURVED_REQUEST_LOG: "1",
  };

  const app = startLoggedProcess({
    bin: CLI_BIN,
    args: ["serve"],
    env: { ...sharedEnv, PORT: String(appPort) },
    leg,
    label: "the app",
    readyLine: `curved listening on http://127.0.0.1:${appPort}`,
  });

  const caddyDir = mkdtempSync(join(tmpdir(), "curved-acceptance-caddy-"));
  const caddyfilePath = join(caddyDir, "Caddyfile");
  writeFileSync(
    caddyfilePath,
    [
      "{",
      "\tadmin off",
      "\tauto_https off",
      "}",
      "",
      "# Plain HTTP on the Caddy origin: `localhost` is already a secure context",
      "# for WebAuthn, and TLS stays the deployment gates' concern. Both loopback",
      "# spellings match so the harness can use 127.0.0.1 while chromium uses",
      "# localhost.",
      "http://localhost:{$ACCEPTANCE_CADDY_PORT}, http://127.0.0.1:{$ACCEPTANCE_CADDY_PORT} {",
      "\timport /etc/caddy/routes.caddy",
      "}",
      "",
    ].join("\n"),
  );
  const containerName = `curved-acceptance-caddy-${process.pid}-${randomBytes(3).toString("hex")}`;
  const caddy = startLoggedProcess({
    bin: "docker",
    args: [
      "run",
      "--rm",
      "--name",
      containerName,
      // The app listens on the host's loopback, so the container shares its net.
      "--network",
      "host",
      "--volume",
      `${caddyfilePath}:/etc/caddy/Caddyfile:ro`,
      "--volume",
      `${ROUTES_SNIPPET}:/etc/caddy/routes.caddy:ro`,
      "--env",
      `ACCEPTANCE_CADDY_PORT=${caddyPort}`,
      "--env",
      `APP_UPSTREAM=127.0.0.1:${appPort}`,
      CADDY_IMAGE,
    ],
    env: sharedEnv,
    leg,
    label: "the caddy container",
  });
  cleanupSteps.push(() => {
    rmSync(caddyDir, { recursive: true, force: true });
    return Promise.resolve();
  });
  cleanupSteps.push(() => removeCaddyContainer(containerName));

  await app.ready;
  const baseUrl = `http://127.0.0.1:${caddyPort}`;
  await Promise.race([
    waitForCaddyReady(baseUrl, { authorization: `Bearer ${uiToken}` }, leg, caddy.logs),
    caddy.exited.then(({ code, signal }) => {
      throw new AcceptanceFailure(
        leg,
        `the caddy container exited before it served a request (code ${code}, signal ${signal})${describeChildLog(caddy.logs)}`,
      );
    }),
  ]);

  return {
    uiToken,
    webhookSecret,
    appPort,
    caddyPort,
    baseUrl,
    // Chromium treats `localhost` as a secure context, which WebAuthn requires.
    browserBaseUrl: `http://localhost:${caddyPort}`,
    logs: {
      app: () => app.logs.stdout,
      caddy: () => `${caddy.logs.stdout}${caddy.logs.stderr}`,
    },
  };
}

function parseSseFrame(raw, at) {
  let event = "message";
  const data = [];
  for (const line of raw.split("\n")) {
    if (line.startsWith("event: ")) {
      event = line.slice("event: ".length).trim();
    } else if (line.startsWith("data: ")) {
      data.push(line.slice("data: ".length));
    }
  }
  return { event, data: data.join("\n"), at };
}

function settleFrameWaiters(state) {
  for (const waiter of [...state.waiters]) {
    const match = state.frames.find(waiter.predicate);
    if (match === undefined) {
      continue;
    }
    state.waiters.delete(waiter);
    clearTimeout(waiter.timer);
    waiter.resolve(match);
  }
}

async function openSseStream(url, headers, leg) {
  const controller = new AbortController();
  // Only the connect (response headers) gets a deadline: the body is the
  // long-lived event stream, whose reads are bounded by the frame waits.
  let connectTimedOut = false;
  const connectTimer = setTimeout(() => {
    connectTimedOut = true;
    controller.abort();
  }, HTTP_REQUEST_TIMEOUT_MS);
  let response;
  try {
    response = await fetch(url, { headers, signal: controller.signal });
  } catch (error) {
    if (connectTimedOut) {
      throw new AcceptanceFailure(
        leg,
        `SSE connect to ${url} timed out after ${HTTP_REQUEST_TIMEOUT_MS}ms`,
      );
    }
    throw error;
  } finally {
    clearTimeout(connectTimer);
  }
  const state = {
    response,
    controller,
    frames: [],
    failure: null,
    waiters: new Set(),
    reader: response.body.getReader(),
    loop: null,
  };
  const decoder = new TextDecoder();
  let buffered = "";
  state.loop = (async () => {
    try {
      while (true) {
        const { value, done } = await state.reader.read();
        if (done) {
          break;
        }
        buffered += decoder.decode(value, { stream: true });
        let index;
        while ((index = buffered.indexOf("\n\n")) !== -1) {
          const raw = buffered.slice(0, index);
          buffered = buffered.slice(index + 2);
          state.frames.push(parseSseFrame(raw, performance.now()));
          settleFrameWaiters(state);
        }
      }
    } catch (error) {
      if (error?.name !== "AbortError") {
        state.failure = error;
      }
    }
  })();
  return state;
}

function waitForFrame(state, predicate, leg, label, budget) {
  const existing = state.frames.find(predicate);
  if (existing !== undefined) {
    return Promise.resolve(existing);
  }
  return new Promise((resolvePromise, rejectPromise) => {
    const remainingMs = Math.max(0, budget.deadlineAt - performance.now());
    const timer = setTimeout(() => {
      state.waiters.delete(waiter);
      rejectPromise(
        new AcceptanceFailure(leg, `${label} did not arrive within ${budget.timeoutMs}ms`),
      );
    }, remainingMs);
    const waiter = {
      predicate,
      timer,
      resolve: (match) => resolvePromise(match),
    };
    state.waiters.add(waiter);
  });
}

async function closeSseStream(state) {
  state.controller.abort();
  try {
    await state.reader.cancel();
  } catch {
    // The stream is already torn down by the abort.
  }
  await state.loop.catch(() => {});
}

async function httpLeg(server, databaseUrl, alphaToken) {
  const leg = "http+sse";
  const {
    baseUrl,
    uiToken,
    appPort,
    logs,
  } = server;
  const bearer = { authorization: `Bearer ${uiToken}` };

  const me = await fetch(`${baseUrl}/api/me`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, me.status === 200, `GET /api/me returned ${me.status}`);
  const meBody = await me.json();
  assert(
    leg,
    meBody?.actor?.type === "human",
    `GET /api/me actor was ${JSON.stringify(meBody)}`,
  );

  // Every request enters through Caddy, so each route family below still gets
  // its own request-log line proving the edge reached the one app: /api/me,
  // /api/projects/<key>, /api/projects/<key>/features, /api/issues (list),
  // /api/issues/<key>, /api/ready, the session routes, the passkey routes, the
  // project/feature and issue writes, the B5 agent flow, the B8 event stream,
  // the streamable HTTP MCP endpoint, and the B9 shell and assets.
  // /api/projects (list) stays out because an app healthcheck polls it.
  const assertOwner = (expected) => assertAppOwner(leg, expected, logs);

  await assertOwner("GET /api/me 200");

  // The public sign-in probe is the passkey availability route: it is what the
  // sign-in page asks through Caddy before any credential exists, and it must
  // never be cached.
  const available = await fetch(`${baseUrl}/api/passkeys/available`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    available.status === 200,
    `GET /api/passkeys/available returned ${available.status}`,
  );
  assert(
    leg,
    available.headers.get("cache-control") === "no-store",
    `GET /api/passkeys/available cache-control was ${JSON.stringify(available.headers.get("cache-control"))}, expected "no-store"`,
  );
  const availableBody = await available.json();
  assert(
    leg,
    typeof availableBody?.available === "boolean",
    `GET /api/passkeys/available returned ${JSON.stringify(truncate(JSON.stringify(availableBody)))}`,
  );
  await assertOwner("GET /api/passkeys/available 200");
  // POST, not GET: B9 makes the app answer every direct GET it does not route
  // with the SPA shell, so only a non-GET request still proves the constant
  // 404 line comes from the app's own request log.
  const ownerProbe = await fetch(`http://127.0.0.1:${appPort}${OWNER_PROBE_PATH}`, {
    method: "POST",
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    ownerProbe.status === 404,
    `direct POST ${OWNER_PROBE_PATH} against the app returned ${ownerProbe.status}`,
  );
  await assertOwner(`POST ${OWNER_PROBE_PATH} 404`);

  const session = await fetch(`${baseUrl}/api/session`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ token: uiToken }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, session.status === 200, `POST /api/session returned ${session.status}`);
  const sessionBody = await session.json();
  assert(
    leg,
    sessionBody?.actor?.type === "human",
    `POST /api/session actor was ${JSON.stringify(sessionBody)}`,
  );
  const setCookie = session.headers.get("set-cookie");
  assert(
    leg,
    typeof setCookie === "string" && setCookie.startsWith("curved_session="),
    `POST /api/session set-cookie was ${JSON.stringify(setCookie)}`,
  );
  const cookiePair = setCookie.split(";")[0].trim();
  assert(
    leg,
    /^curved_session=[A-Za-z0-9_-]{32}$/.test(cookiePair),
    `session cookie was ${cookiePair}, expected an opaque curved_session nonce`,
  );
  // The app must log the create: the edge forwards POST /api/session.
  await assertOwner("POST /api/session 200");

  // B10 passkey routes: the session cookie from above drives the authenticated
  // branches, and fixed invalid inputs keep the status stable, so the
  // request-log line alone proves the edge reached the app.
  const passkeyHeaders = { cookie: cookiePair };
  const passkeysList = await fetch(`${baseUrl}/api/passkeys`, {
    headers: passkeyHeaders,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, passkeysList.status === 200, `GET /api/passkeys returned ${passkeysList.status}`);
  const passkeysListBody = await passkeysList.json();
  assert(
    leg,
    Array.isArray(passkeysListBody?.passkeys),
    `GET /api/passkeys returned ${JSON.stringify(truncate(JSON.stringify(passkeysListBody)))}`,
  );
  await assertOwner("GET /api/passkeys 200");

  const registrationOptions = await fetch(`${baseUrl}/api/passkeys/options`, {
    method: "POST",
    headers: { ...passkeyHeaders, "content-type": "application/json" },
    body: "{}",
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    registrationOptions.status === 200,
    `POST /api/passkeys/options returned ${registrationOptions.status}`,
  );
  const registrationOptionsBody = await registrationOptions.json();
  assert(
    leg,
    typeof registrationOptionsBody?.challengeId === "string" &&
      registrationOptionsBody.challengeId !== "" &&
      typeof registrationOptionsBody?.options?.challenge === "string",
    `POST /api/passkeys/options returned ${JSON.stringify(truncate(JSON.stringify(registrationOptionsBody)))}`,
  );
  await assertOwner("POST /api/passkeys/options 200");

  // Registration finish: an unknown challenge is the first validation; it is
  // a 400.
  const missingChallenge = "acceptance-missing-challenge";
  const registrationFinish = await fetch(`${baseUrl}/api/passkeys`, {
    method: "POST",
    headers: { ...passkeyHeaders, "content-type": "application/json" },
    body: JSON.stringify({ challengeId: missingChallenge, response: {} }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    registrationFinish.status === 400,
    `POST /api/passkeys with an unknown challenge returned ${registrationFinish.status}`,
  );
  await assertOwner("POST /api/passkeys 400");

  const missingPasskey = "acceptance-missing-passkey";
  const deleteMissing = await fetch(`${baseUrl}/api/passkeys/${missingPasskey}`, {
    method: "DELETE",
    headers: passkeyHeaders,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    deleteMissing.status === 404,
    `DELETE /api/passkeys/${missingPasskey} returned ${deleteMissing.status}`,
  );
  await assertOwner(`DELETE /api/passkeys/${missingPasskey} 404`);

  // Sign-in options: no localhost credential exists yet in this leg, so the
  // start call rejects with validation, a 400.
  const loginOptions = await fetch(`${baseUrl}/api/session/passkey/options`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    loginOptions.status === 400,
    `POST /api/session/passkey/options returned ${loginOptions.status}`,
  );
  await assertOwner("POST /api/session/passkey/options 400");

  // Sign-in finish: an unknown challenge is not_authenticated, a 401
  // independent of the response material.
  const loginFinish = await fetch(`${baseUrl}/api/session/passkey`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ challengeId: missingChallenge, response: {} }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    loginFinish.status === 401,
    `POST /api/session/passkey with an unknown challenge returned ${loginFinish.status}`,
  );
  await assertOwner("POST /api/session/passkey 401");

  // An unauthenticated GET on exactly /api/events is a completed 401 response,
  // so it logs a request line; the open stream below never finishes, and a
  // request line is only written when its response finishes, so the streaming
  // request cannot prove the route.
  const eventsProbe = await fetch(`${baseUrl}/api/events`, {
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    eventsProbe.status === 401,
    `unauthenticated GET /api/events returned ${eventsProbe.status}`,
  );
  const eventsProbeBody = await eventsProbe.json();
  assert(
    leg,
    eventsProbeBody?.error?.code === "not_authenticated",
    `unauthenticated GET /api/events body was ${JSON.stringify(truncate(JSON.stringify(eventsProbeBody)))}`,
  );
  await assertOwner("GET /api/events 401");

  // The streamable HTTP MCP endpoint rides the same Caddy edge. An
  // unauthenticated initialize is a completed 401; a valid agent initialize
  // proves the path reaches the app and returns a session over SSE.
  const mcpHeaders = {
    "content-type": "application/json",
    accept: "application/json, text/event-stream",
  };
  const mcpInitialize = JSON.stringify({
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: {
      protocolVersion: "2025-11-25",
      capabilities: {},
      clientInfo: { name: "acceptance", version: "1.0" },
    },
  });
  const mcpUnauth = await fetch(`${baseUrl}/mcp`, {
    method: "POST",
    headers: mcpHeaders,
    body: mcpInitialize,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, mcpUnauth.status === 401, `unauthenticated POST /mcp returned ${mcpUnauth.status}`);
  const mcpUnauthBody = await mcpUnauth.json();
  assert(
    leg,
    mcpUnauthBody?.error?.code === "not_authenticated",
    `unauthenticated POST /mcp body was ${JSON.stringify(truncate(JSON.stringify(mcpUnauthBody)))}`,
  );
  await assertOwner("POST /mcp 401");

  const mcpInit = await fetch(`${baseUrl}/mcp`, {
    method: "POST",
    headers: { ...mcpHeaders, authorization: `Bearer ${alphaToken}` },
    body: mcpInitialize,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, mcpInit.status === 200, `POST /mcp initialize returned ${mcpInit.status}`);
  assert(
    leg,
    typeof mcpInit.headers.get("mcp-session-id") === "string",
    "POST /mcp initialize returned no Mcp-Session-Id header",
  );
  const mcpInitText = await mcpInit.text();
  assert(
    leg,
    mcpInitText.includes('"serverInfo"'),
    `POST /mcp initialize body was ${JSON.stringify(truncate(mcpInitText))}`,
  );
  await assertOwner("POST /mcp 200");

  const stream = await openSseStream(`${baseUrl}/api/events`, { cookie: cookiePair }, leg);
  assert(leg, stream.response.status === 200, `GET /api/events returned ${stream.response.status}`);
  await waitForFrame(stream, (frame) => frame.event === "ready", leg, "SSE ready frame", {
    deadlineAt: performance.now() + SSE_READY_TIMEOUT_MS,
    timeoutMs: SSE_READY_TIMEOUT_MS,
  });
  assert(
    leg,
    stream.frames[0]?.event === "ready",
    `first SSE frame was ${JSON.stringify(stream.frames[0] ?? null)}`,
  );

  const issuesResponse = await fetch(`${baseUrl}/api/issues?project=${PROJECT_KEY}`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    issuesResponse.status === 200,
    `GET /api/issues?project=${PROJECT_KEY} returned ${issuesResponse.status}`,
  );
  const issuesBody = await issuesResponse.json();
  assert(
    leg,
    Array.isArray(issuesBody.issues) && issuesBody.issues.length > 0,
    `GET /api/issues?project=${PROJECT_KEY} returned ${JSON.stringify(truncate(JSON.stringify(issuesBody)))}`,
  );
  const projectId = issuesBody.issues[0].projectId;
  assert(leg, Number.isInteger(projectId), `project id was ${JSON.stringify(projectId)}`);
  // The list shape of /api/issues; the query string is dropped from the request log.
  await assertOwner("GET /api/issues 200");

  // CRV-3: the HTTP surface carries parent on create and children on detail.
  // Dedicated projects again keep the ${PROJECT_KEY} numbering intact.
  const postIssue = async (body) => {
    const response = await fetch(`${baseUrl}/api/issues`, {
      method: "POST",
      headers: { ...bearer, "content-type": "application/json" },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
    });
    const raw = await response.text();
    let parsed = null;
    try {
      parsed = JSON.parse(raw);
    } catch {
      parsed = null;
    }
    return { status: response.status, body: parsed, raw };
  };
  const createProject = async (key, name) => {
    const response = await fetch(`${baseUrl}/api/projects`, {
      method: "POST",
      headers: { ...bearer, "content-type": "application/json" },
      body: JSON.stringify({ key, name }),
      signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
    });
    const raw = await response.text();
    let body = null;
    try {
      body = JSON.parse(raw);
    } catch {
      body = null;
    }
    return { status: response.status, body, raw };
  };

  // CRV-15: the feature routes share the issues_changed channel. This project
  // holds the feature checks so ${PROJECT_KEY} stays feature-free for the
  // browser leg's empty-state assertion, while both a feature insert and a
  // status move still prove they wake the open stream with their project id.
  const postFeature = async (projectKey, body, headers = bearer) => {
    const response = await fetch(
      `${baseUrl}/api/projects/${projectKey}/features`,
      {
        method: "POST",
        headers: { ...headers, "content-type": "application/json" },
        body: JSON.stringify(body),
        signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
      },
    );
    const raw = await response.text();
    let parsed = null;
    try {
      parsed = JSON.parse(raw);
    } catch {
      parsed = null;
    }
    return { status: response.status, body: parsed, raw };
  };
  const patchFeature = async (projectKey, number, status, headers = bearer) => {
    const response = await fetch(
      `${baseUrl}/api/projects/${projectKey}/features/${number}`,
      {
        method: "PATCH",
        headers: { ...headers, "content-type": "application/json" },
        body: JSON.stringify({ status }),
        signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
      },
    );
    const raw = await response.text();
    let parsed = null;
    try {
      parsed = JSON.parse(raw);
    } catch {
      parsed = null;
    }
    return { status: response.status, body: parsed, raw };
  };

  const featureProject = "HFE";
  const featureProjectCreated = await createProject(featureProject, "Http features");
  assert(
    leg,
    featureProjectCreated.status === 201,
    `POST /api/projects ${featureProject} returned ${featureProjectCreated.status}: ${truncate(featureProjectCreated.raw)}`,
  );
  await assertOwner("POST /api/projects 201");
  const featureProjectId = featureProjectCreated.body?.project?.id;
  assert(
    leg,
    Number.isInteger(featureProjectId),
    `POST /api/projects ${featureProject} returned no id: ${truncate(featureProjectCreated.raw)}`,
  );

  const featureCreateStartedAt = performance.now();
  const featureCreated = await postFeature(featureProject, {
    title: "Http planned feature",
    description: "Feature description",
  });
  const featureCreateFinishedAt = performance.now();
  assert(
    leg,
    featureCreated.status === 201,
    `POST /api/projects/${featureProject}/features returned ${featureCreated.status}: ${truncate(featureCreated.raw)}`,
  );
  await assertOwner(`POST /api/projects/${featureProject}/features 201`);
  const createdFeature = featureCreated.body?.feature;
  assert(
    leg,
    createdFeature?.projectId === featureProjectId &&
      createdFeature?.projectKey === featureProject &&
      createdFeature?.number === 1 &&
      createdFeature?.title === "Http planned feature" &&
      createdFeature?.description === "Feature description" &&
      createdFeature?.status === "planned" &&
      JSON.stringify(createdFeature?.allowedTransitions) ===
        JSON.stringify(["in_progress"]) &&
      typeof createdFeature?.createdAt === "string" &&
      typeof createdFeature?.updatedAt === "string",
    `POST /api/projects/${featureProject}/features returned ${JSON.stringify(truncate(JSON.stringify(createdFeature)))}`,
  );
  await waitForFrame(
    stream,
    (frame) =>
      frame.event === "issues_changed" &&
      frame.data.trim() === String(featureProjectId) &&
      frame.at >= featureCreateStartedAt,
    leg,
    `issues_changed(${featureProjectId}) after the feature create`,
    {
      deadlineAt: featureCreateFinishedAt + SSE_CHANGE_TIMEOUT_MS,
      timeoutMs: SSE_CHANGE_TIMEOUT_MS,
    },
  );

  const cookieFeatureList = await fetch(
    `${baseUrl}/api/projects/${featureProject}/features`,
    {
      headers: { cookie: cookiePair },
      signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
    },
  );
  assert(
    leg,
    cookieFeatureList.status === 200,
    `GET /api/projects/${featureProject}/features (session cookie) returned ${cookieFeatureList.status}`,
  );
  const cookieFeatureListBody = await cookieFeatureList.json();
  assert(
    leg,
    Array.isArray(cookieFeatureListBody?.features) &&
      cookieFeatureListBody.features.length === 1 &&
      cookieFeatureListBody.features[0]?.number === 1,
    `GET /api/projects/${featureProject}/features returned ${JSON.stringify(truncate(JSON.stringify(cookieFeatureListBody)))}`,
  );

  const plannedFeatureList = await fetch(
    `${baseUrl}/api/projects/${featureProject}/features?status=planned`,
    { headers: bearer, signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS) },
  );
  assert(
    leg,
    plannedFeatureList.status === 200,
    `GET /api/projects/${featureProject}/features?status=planned returned ${plannedFeatureList.status}`,
  );
  const plannedFeatureListBody = await plannedFeatureList.json();
  assert(
    leg,
    Array.isArray(plannedFeatureListBody?.features) &&
      plannedFeatureListBody.features.length === 1,
    `GET /api/projects/${featureProject}/features?status=planned returned ${JSON.stringify(truncate(JSON.stringify(plannedFeatureListBody)))}`,
  );
  const doneFeatureList = await fetch(
    `${baseUrl}/api/projects/${featureProject}/features?status=done`,
    { headers: bearer, signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS) },
  );
  assert(
    leg,
    doneFeatureList.status === 200,
    `GET /api/projects/${featureProject}/features?status=done returned ${doneFeatureList.status}`,
  );
  const doneFeatureListBody = await doneFeatureList.json();
  assert(
    leg,
    Array.isArray(doneFeatureListBody?.features) &&
      doneFeatureListBody.features.length === 0,
    `GET /api/projects/${featureProject}/features?status=done returned ${JSON.stringify(truncate(JSON.stringify(doneFeatureListBody)))}`,
  );

  const featureMoveStartedAt = performance.now();
  const featureMoved = await patchFeature(featureProject, 1, "in_progress");
  const featureMoveFinishedAt = performance.now();
  assert(
    leg,
    featureMoved.status === 200,
    `PATCH /api/projects/${featureProject}/features/1 returned ${featureMoved.status}: ${truncate(featureMoved.raw)}`,
  );
  await assertOwner(`PATCH /api/projects/${featureProject}/features/1 200`);
  assert(
    leg,
    featureMoved.body?.feature?.status === "in_progress" &&
      JSON.stringify(featureMoved.body?.feature?.allowedTransitions) ===
        JSON.stringify(["planned", "done"]),
    `PATCH /api/projects/${featureProject}/features/1 returned ${JSON.stringify(truncate(JSON.stringify(featureMoved.body?.feature)))}`,
  );
  await waitForFrame(
    stream,
    (frame) =>
      frame.event === "issues_changed" &&
      frame.data.trim() === String(featureProjectId) &&
      frame.at >= featureMoveStartedAt,
    leg,
    `issues_changed(${featureProjectId}) after the feature move`,
    {
      deadlineAt: featureMoveFinishedAt + SSE_CHANGE_TIMEOUT_MS,
      timeoutMs: SSE_CHANGE_TIMEOUT_MS,
    },
  );

  const agentFeature = await postFeature(
    featureProject,
    { title: "Agent planned feature" },
    { authorization: `Bearer ${alphaToken}` },
  );
  assert(
    leg,
    agentFeature.status === 201,
    `POST /api/projects/${featureProject}/features (agent) returned ${agentFeature.status}: ${truncate(agentFeature.raw)}`,
  );
  await assertOwner(`POST /api/projects/${featureProject}/features 201`);
  assert(
    leg,
    agentFeature.body?.feature?.number === 2 &&
      agentFeature.body?.feature?.status === "planned",
    `POST /api/projects/${featureProject}/features (agent) returned ${JSON.stringify(truncate(JSON.stringify(agentFeature.body?.feature)))}`,
  );

  const agentFeatureMove = await patchFeature(
    featureProject,
    2,
    "done",
    { authorization: `Bearer ${alphaToken}` },
  );
  assert(
    leg,
    agentFeatureMove.status === 403 &&
      agentFeatureMove.body?.error?.code === "forbidden_transition",
    `PATCH /api/projects/${featureProject}/features/2 (agent) returned ${agentFeatureMove.status}: ${truncate(agentFeatureMove.raw)}`,
  );
  await assertOwner(`PATCH /api/projects/${featureProject}/features/2 403`);

  const malformedFeatureNumber = await patchFeature(
    featureProject,
    "abc",
    "in_progress",
  );
  assert(
    leg,
    malformedFeatureNumber.status === 404 &&
      malformedFeatureNumber.body?.error?.code === "not_found",
    `PATCH /api/projects/${featureProject}/features/abc returned ${malformedFeatureNumber.status}: ${truncate(malformedFeatureNumber.raw)}`,
  );
  await assertOwner(`PATCH /api/projects/${featureProject}/features/abc 404`);

  const illegalFeatureMove = await patchFeature(featureProject, 2, "done");
  assert(
    leg,
    illegalFeatureMove.status === 409 &&
      illegalFeatureMove.body?.error?.code === "illegal_transition",
    `PATCH /api/projects/${featureProject}/features/2 from planned to done returned ${illegalFeatureMove.status}: ${truncate(illegalFeatureMove.raw)}`,
  );
  await assertOwner(`PATCH /api/projects/${featureProject}/features/2 409`);

  const hierarchyProject = "HIE";
  const hierarchyProjectCreated = await createProject(hierarchyProject, "Hierarchy");
  assert(
    leg,
    hierarchyProjectCreated.status === 201,
    `POST /api/projects ${hierarchyProject} returned ${hierarchyProjectCreated.status}: ${truncate(hierarchyProjectCreated.raw)}`,
  );
  await assertOwner("POST /api/projects 201");
  const httpParent = await postIssue({
    project: hierarchyProject,
    title: "HTTP hierarchy parent",
  });
  assert(
    leg,
    httpParent.status === 201,
    `POST /api/issues parent returned ${httpParent.status}: ${truncate(httpParent.raw)}`,
  );
  const httpParentKey = httpParent.body?.issue?.key;
  assert(
    leg,
    typeof httpParentKey === "string" && httpParentKey.startsWith(`${hierarchyProject}-`),
    `parent issue body was ${JSON.stringify(truncate(httpParent.raw))}`,
  );
  await assertOwner("POST /api/issues 201");
  const httpChild = await postIssue({
    project: hierarchyProject,
    title: "HTTP hierarchy child",
    parent: httpParentKey,
  });
  assert(
    leg,
    httpChild.status === 201,
    `POST /api/issues child returned ${httpChild.status}: ${truncate(httpChild.raw)}`,
  );
  const httpChildKey = httpChild.body?.issue?.key;
  assert(
    leg,
    typeof httpChildKey === "string" && httpChildKey.startsWith(`${hierarchyProject}-`),
    `child issue body was ${JSON.stringify(truncate(httpChild.raw))}`,
  );
  await assertOwner("POST /api/issues 201");

  const httpParentDetail = await fetch(`${baseUrl}/api/issues/${httpParentKey}`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    httpParentDetail.status === 200,
    `GET /api/issues/${httpParentKey} returned ${httpParentDetail.status}`,
  );
  const httpParentDetailBody = await httpParentDetail.json();
  const httpChildKeys = Array.isArray(httpParentDetailBody?.children)
    ? httpParentDetailBody.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    httpChildKeys.includes(httpChildKey),
    `GET /api/issues/${httpParentKey} children were ${JSON.stringify(httpChildKeys)}, expected ${httpChildKey}`,
  );

  const httpChildDetail = await fetch(`${baseUrl}/api/issues/${httpChildKey}`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    httpChildDetail.status === 200,
    `GET /api/issues/${httpChildKey} returned ${httpChildDetail.status}`,
  );
  const httpChildDetailBody = await httpChildDetail.json();
  assert(
    leg,
    httpChildDetailBody?.issue?.parentKey === httpParentKey,
    `GET /api/issues/${httpChildKey} issue.parentKey was ${JSON.stringify(httpChildDetailBody?.issue?.parentKey)}`,
  );
  // The detail shape of /api/issues/*; the query string is dropped from the request log.
  await assertOwner(`GET /api/issues/${httpParentKey} 200`);

  const crossProject = "HXO";
  const crossProjectCreated = await createProject(crossProject, "Other");
  assert(
    leg,
    crossProjectCreated.status === 201,
    `POST /api/projects ${crossProject} returned ${crossProjectCreated.status}: ${truncate(crossProjectCreated.raw)}`,
  );
  await assertOwner("POST /api/projects 201");
  const crossProjectChild = await postIssue({
    project: crossProject,
    title: "Cross-project child",
    parent: httpParentKey,
  });
  assert(
    leg,
    crossProjectChild.status === 400,
    `cross-project child returned ${crossProjectChild.status}: ${truncate(crossProjectChild.raw)}`,
  );
  assert(
    leg,
    /is in project/.test(String(crossProjectChild.body?.error?.message ?? "")),
    `cross-project child error was ${JSON.stringify(truncate(crossProjectChild.raw))}`,
  );

  // B4: issue create, patch, label replacement, and unblock re-enter through
  // Caddy. Each family gets its own request line for assertOwner, and the
  // behavior matches the HTTP contract: field edits append no event, labels
  // replace as one sorted set with exactly one event per call, agents may not
  // patch or label, and unblock clears the reason exactly once.
  const issueWrite = async (method, path, body, headers = bearer) => {
    const response = await fetch(`${baseUrl}${path}`, {
      method,
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
    });
    const raw = await response.text();
    let parsed = null;
    try {
      parsed = JSON.parse(raw);
    } catch {
      parsed = null;
    }
    return { status: response.status, body: parsed, raw };
  };

  const beforeIssuePatch = await issueDetail(baseUrl, bearer, httpChildKey);
  assert(
    leg,
    beforeIssuePatch.status === 200 && Array.isArray(beforeIssuePatch.body?.events),
    `GET /api/issues/${httpChildKey} before PATCH returned ${beforeIssuePatch.status}: ${truncate(JSON.stringify(beforeIssuePatch.body))}`,
  );
  const issuePatch = await issueWrite("PATCH", `/api/issues/${httpChildKey}`, {
    title: "HTTP patched child",
    description: "HTTP patched summary",
  });
  assert(
    leg,
    issuePatch.status === 200 &&
      issuePatch.body?.issue?.key === httpChildKey &&
      issuePatch.body?.issue?.title === "HTTP patched child" &&
      issuePatch.body?.issue?.description === "HTTP patched summary" &&
      issuePatch.body?.issue?.parentKey === httpParentKey,
    `PATCH /api/issues/${httpChildKey} returned ${issuePatch.status}: ${truncate(issuePatch.raw)}`,
  );
  await assertOwner(`PATCH /api/issues/${httpChildKey} 200`);
  const afterIssuePatch = await issueDetail(baseUrl, bearer, httpChildKey);
  assert(
    leg,
    afterIssuePatch.body?.events?.length === beforeIssuePatch.body.events.length,
    `PATCH /api/issues/${httpChildKey} changed the timeline from ${beforeIssuePatch.body.events.length} to ${JSON.stringify(afterIssuePatch.body?.events?.length)}, expected no new event`,
  );

  // CRV-61: parent PATCH reparents and clears while preserving the project,
  // moves the child between the two parents' children lists, and appends no
  // timeline event on the child or either parent.
  const httpSecondParent = await postIssue({
    project: hierarchyProject,
    title: "HTTP hierarchy second parent",
  });
  assert(
    leg,
    httpSecondParent.status === 201 &&
      typeof httpSecondParent.body?.issue?.key === "string" &&
      httpSecondParent.body.issue.key.startsWith(`${hierarchyProject}-`),
    `POST /api/issues second parent returned ${httpSecondParent.status}: ${truncate(httpSecondParent.raw)}`,
  );
  const httpSecondParentKey = httpSecondParent.body.issue.key;
  const httpSecondParentId = httpSecondParent.body.issue.id;
  await assertOwner("POST /api/issues 201");
  const httpSecondParentBaseline = await issueDetail(
    baseUrl,
    bearer,
    httpSecondParentKey,
  );
  assert(
    leg,
    httpSecondParentBaseline.status === 200 &&
      Array.isArray(httpSecondParentBaseline.body?.events),
    `GET /api/issues/${httpSecondParentKey} before reparent returned ${httpSecondParentBaseline.status}`,
  );
  await assertOwner(`GET /api/issues/${httpSecondParentKey} 200`);

  const httpReparent = await issueWrite(
    "PATCH",
    `/api/issues/${httpChildKey}`,
    { parent: httpSecondParentKey },
  );
  assert(
    leg,
    httpReparent.status === 200 &&
      httpReparent.body?.issue?.key === httpChildKey &&
      httpReparent.body?.issue?.parentKey === httpSecondParentKey &&
      httpReparent.body?.issue?.parentId === httpSecondParentId &&
      httpReparent.body?.issue?.projectKey === hierarchyProject,
    `PATCH /api/issues/${httpChildKey} parent returned ${httpReparent.status}: ${truncate(httpReparent.raw)}`,
  );
  await assertOwner(`PATCH /api/issues/${httpChildKey} 200`);
  const childAfterReparent = await issueDetail(baseUrl, bearer, httpChildKey);
  assert(
    leg,
    childAfterReparent.status === 200 &&
      childAfterReparent.body?.issue?.parentKey === httpSecondParentKey &&
      childAfterReparent.body?.issue?.parentId === httpSecondParentId &&
      childAfterReparent.body?.issue?.projectKey === hierarchyProject &&
      childAfterReparent.body?.events?.length === afterIssuePatch.body.events.length,
    `PATCH /api/issues/${httpChildKey} reparent left ${JSON.stringify({
      status: childAfterReparent.status,
      parentKey: childAfterReparent.body?.issue?.parentKey,
      parentId: childAfterReparent.body?.issue?.parentId,
      projectKey: childAfterReparent.body?.issue?.projectKey,
      events: childAfterReparent.body?.events?.length,
    })}, expected parent ${httpSecondParentKey} and ${afterIssuePatch.body.events.length} events`,
  );
  await assertOwner(`GET /api/issues/${httpChildKey} 200`);
  const oldParentAfterReparent = await issueDetail(
    baseUrl,
    bearer,
    httpParentKey,
  );
  const oldParentChildrenAfterReparent = Array.isArray(
    oldParentAfterReparent.body?.children,
  )
    ? oldParentAfterReparent.body.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    oldParentAfterReparent.status === 200 &&
      !oldParentChildrenAfterReparent.includes(httpChildKey) &&
      oldParentAfterReparent.body?.events?.length ===
        httpParentDetailBody.events.length,
    `GET /api/issues/${httpParentKey} after reparent returned ${JSON.stringify({
      status: oldParentAfterReparent.status,
      children: oldParentChildrenAfterReparent,
      events: oldParentAfterReparent.body?.events?.length,
    })}, expected it to omit ${httpChildKey} with ${httpParentDetailBody.events.length} events`,
  );
  await assertOwner(`GET /api/issues/${httpParentKey} 200`);
  const newParentAfterReparent = await issueDetail(
    baseUrl,
    bearer,
    httpSecondParentKey,
  );
  const newParentChildrenAfterReparent = Array.isArray(
    newParentAfterReparent.body?.children,
  )
    ? newParentAfterReparent.body.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    newParentAfterReparent.status === 200 &&
      newParentChildrenAfterReparent.includes(httpChildKey) &&
      newParentAfterReparent.body?.events?.length ===
        httpSecondParentBaseline.body.events.length,
    `GET /api/issues/${httpSecondParentKey} after reparent returned ${JSON.stringify({
      status: newParentAfterReparent.status,
      children: newParentChildrenAfterReparent,
      events: newParentAfterReparent.body?.events?.length,
    })}, expected it to include ${httpChildKey} with ${httpSecondParentBaseline.body.events.length} events`,
  );
  await assertOwner(`GET /api/issues/${httpSecondParentKey} 200`);

  const httpClearParent = await issueWrite(
    "PATCH",
    `/api/issues/${httpChildKey}`,
    { parent: null },
  );
  assert(
    leg,
    httpClearParent.status === 200 &&
      httpClearParent.body?.issue?.key === httpChildKey &&
      httpClearParent.body?.issue?.parentKey === null &&
      httpClearParent.body?.issue?.parentId === null &&
      httpClearParent.body?.issue?.projectKey === hierarchyProject,
    `PATCH /api/issues/${httpChildKey} clear parent returned ${httpClearParent.status}: ${truncate(httpClearParent.raw)}`,
  );
  await assertOwner(`PATCH /api/issues/${httpChildKey} 200`);
  const childAfterClear = await issueDetail(baseUrl, bearer, httpChildKey);
  assert(
    leg,
    childAfterClear.status === 200 &&
      childAfterClear.body?.issue?.parentKey === null &&
      childAfterClear.body?.issue?.parentId === null &&
      childAfterClear.body?.issue?.projectKey === hierarchyProject &&
      childAfterClear.body?.events?.length === afterIssuePatch.body.events.length,
    `PATCH /api/issues/${httpChildKey} clear left ${JSON.stringify({
      status: childAfterClear.status,
      parentKey: childAfterClear.body?.issue?.parentKey,
      parentId: childAfterClear.body?.issue?.parentId,
      projectKey: childAfterClear.body?.issue?.projectKey,
      events: childAfterClear.body?.events?.length,
    })}, expected no parent and ${afterIssuePatch.body.events.length} events`,
  );
  await assertOwner(`GET /api/issues/${httpChildKey} 200`);
  const oldParentAfterClear = await issueDetail(
    baseUrl,
    bearer,
    httpParentKey,
  );
  const oldParentChildrenAfterClear = Array.isArray(
    oldParentAfterClear.body?.children,
  )
    ? oldParentAfterClear.body.children.map((entry) => entry?.key)
    : [];
  const formerParentAfterClear = await issueDetail(
    baseUrl,
    bearer,
    httpSecondParentKey,
  );
  const formerParentChildrenAfterClear = Array.isArray(
    formerParentAfterClear.body?.children,
  )
    ? formerParentAfterClear.body.children.map((entry) => entry?.key)
    : [];
  assert(
    leg,
    oldParentAfterClear.status === 200 &&
      !oldParentChildrenAfterClear.includes(httpChildKey) &&
      oldParentAfterClear.body?.events?.length ===
        httpParentDetailBody.events.length &&
      formerParentAfterClear.status === 200 &&
      !formerParentChildrenAfterClear.includes(httpChildKey) &&
      formerParentAfterClear.body?.events?.length ===
        httpSecondParentBaseline.body.events.length,
    `parent child lists after clear were old=${JSON.stringify(oldParentChildrenAfterClear)} former=${JSON.stringify(formerParentChildrenAfterClear)}, expected neither to list ${httpChildKey}; events old=${JSON.stringify(oldParentAfterClear.body?.events?.length)} former=${JSON.stringify(formerParentAfterClear.body?.events?.length)}`,
  );
  await assertOwner(`GET /api/issues/${httpParentKey} 200`);
  await assertOwner(`GET /api/issues/${httpSecondParentKey} 200`);

  const agentIssuePatch = await issueWrite(
    "PATCH",
    `/api/issues/${httpChildKey}`,
    { title: "Agent edit" },
    { authorization: `Bearer ${alphaToken}` },
  );
  assert(
    leg,
    agentIssuePatch.status === 403 &&
      agentIssuePatch.body?.error?.code === "forbidden_transition",
    `PATCH /api/issues/${httpChildKey} (agent) returned ${agentIssuePatch.status}: ${truncate(agentIssuePatch.raw)}`,
  );
  await assertOwner(`PATCH /api/issues/${httpChildKey} 403`);

  const issueLabels = await issueWrite("POST", `/api/issues/${httpChildKey}/labels`, {
    labels: [" zeta ", "Bug", "bug"],
  });
  assert(
    leg,
    issueLabels.status === 200 &&
      JSON.stringify(issueLabels.body?.issue?.labels) ===
        JSON.stringify(["Bug", "bug", "zeta"]),
    `POST /api/issues/${httpChildKey}/labels returned ${issueLabels.status}: ${truncate(issueLabels.raw)}`,
  );
  await assertOwner(`POST /api/issues/${httpChildKey}/labels 200`);
  const firstLabelTimeline = await issueDetail(baseUrl, bearer, httpChildKey);
  const firstLabelEvents = (firstLabelTimeline.body?.events ?? []).filter(
    (event) => event?.kind === "labels",
  );
  assert(
    leg,
    firstLabelEvents.length === 1,
    `GET /api/issues/${httpChildKey} listed ${firstLabelEvents.length} labels events after one set, expected 1`,
  );

  const agentIssueLabels = await issueWrite(
    "POST",
    `/api/issues/${httpChildKey}/labels`,
    { labels: [] },
    { authorization: `Bearer ${alphaToken}` },
  );
  assert(
    leg,
    agentIssueLabels.status === 403 &&
      agentIssueLabels.body?.error?.code === "forbidden_transition",
    `POST /api/issues/${httpChildKey}/labels (agent) returned ${agentIssueLabels.status}: ${truncate(agentIssueLabels.raw)}`,
  );
  await assertOwner(`POST /api/issues/${httpChildKey}/labels 403`);

  const clearedLabels = await issueWrite("POST", `/api/issues/${httpChildKey}/labels`, {
    labels: [],
  });
  assert(
    leg,
    clearedLabels.status === 200 &&
      Array.isArray(clearedLabels.body?.issue?.labels) &&
      clearedLabels.body.issue.labels.length === 0,
    `POST /api/issues/${httpChildKey}/labels (clear) returned ${clearedLabels.status}: ${truncate(clearedLabels.raw)}`,
  );
  await assertOwner(`POST /api/issues/${httpChildKey}/labels 200`);
  const clearedLabelTimeline = await issueDetail(baseUrl, bearer, httpChildKey);
  const clearedLabelEvents = (clearedLabelTimeline.body?.events ?? []).filter(
    (event) => event?.kind === "labels",
  );
  assert(
    leg,
    clearedLabelEvents.length === 2,
    `GET /api/issues/${httpChildKey} listed ${clearedLabelEvents.length} labels events after a set and a clear, expected 2`,
  );

  // Unblock needs a blocked issue: create one, let the agent claim it, and use
  // POST /api/issues/<key>/block to put it in that state.
  const unblockProbe = await postIssue({
    project: hierarchyProject,
    title: "HTTP unblock probe",
    status: "todo",
  });
  assert(
    leg,
    unblockProbe.status === 201,
    `POST /api/issues unblock probe returned ${unblockProbe.status}: ${truncate(unblockProbe.raw)}`,
  );
  await assertOwner("POST /api/issues 201");
  const unblockKey = unblockProbe.body?.issue?.key;
  assert(
    leg,
    typeof unblockKey === "string" && unblockKey.startsWith(`${hierarchyProject}-`),
    `unblock probe body was ${JSON.stringify(truncate(unblockProbe.raw))}`,
  );

  const unblockClaim = await runCli(databaseUrl, ["claim", hierarchyProject], alphaToken);
  assert(
    leg,
    unblockClaim.code === 0 && unblockClaim.stdout.trim() === `claimed ${unblockKey}`,
    `claim ${hierarchyProject} exited ${unblockClaim.code}: ${describe(unblockClaim)}`,
  );

  const blockProbe = await issueWrite(
    "POST",
    `/api/issues/${unblockKey}/block`,
    { reason: "acceptance block" },
    { authorization: `Bearer ${alphaToken}` },
  );
  assert(
    leg,
    blockProbe.status === 200 &&
      blockProbe.body?.issue?.key === unblockKey &&
      blockProbe.body?.issue?.blockedReason === "acceptance block",
    `POST /api/issues/${unblockKey}/block returned ${blockProbe.status}: ${truncate(blockProbe.raw)}`,
  );
  // Block is a B5 agent-flow action; its own request line proves the edge
  // reached the app.
  await assertOwner(`POST /api/issues/${unblockKey}/block 200`);

  const unblockedProbe = await issueWrite(
    "POST",
    `/api/issues/${unblockKey}/unblock`,
    {},
  );
  assert(
    leg,
    unblockedProbe.status === 200 &&
      unblockedProbe.body?.issue?.key === unblockKey &&
      unblockedProbe.body?.issue?.blockedReason === null,
    `POST /api/issues/${unblockKey}/unblock returned ${unblockedProbe.status}: ${truncate(unblockedProbe.raw)}`,
  );
  await assertOwner(`POST /api/issues/${unblockKey}/unblock 200`);

  const reUnblockedProbe = await issueWrite(
    "POST",
    `/api/issues/${unblockKey}/unblock`,
    {},
  );
  assert(
    leg,
    reUnblockedProbe.status === 400 &&
      reUnblockedProbe.body?.error?.code === "validation",
    `POST /api/issues/${unblockKey}/unblock again returned ${reUnblockedProbe.status}: ${truncate(reUnblockedProbe.raw)}`,
  );
  await assertOwner(`POST /api/issues/${unblockKey}/unblock 400`);

  // B5: the agent flow (transition, comments, relations add/remove, block,
  // release, and claim-next) re-enters through Caddy. Each family below gets
  // its own request line.
  const issueTransition = await issueWrite(
    "POST",
    `/api/issues/${httpChildKey}/transition`,
    { to: "todo", body: "acceptance agent-flow transition" },
  );
  assert(
    leg,
    issueTransition.status === 200 &&
      issueTransition.body?.issue?.key === httpChildKey &&
      issueTransition.body?.issue?.status === "todo",
    `POST /api/issues/${httpChildKey}/transition returned ${issueTransition.status}: ${truncate(issueTransition.raw)}`,
  );
  await assertOwner(`POST /api/issues/${httpChildKey}/transition 200`);

  const issueComment = await issueWrite(
    "POST",
    `/api/issues/${httpParentKey}/comments`,
    { body: "acceptance agent-flow comment" },
  );
  assert(
    leg,
    issueComment.status === 201 &&
      issueComment.body?.event?.kind === "comment" &&
      issueComment.body?.event?.body === "acceptance agent-flow comment",
    `POST /api/issues/${httpParentKey}/comments returned ${issueComment.status}: ${truncate(issueComment.raw)}`,
  );
  await assertOwner(`POST /api/issues/${httpParentKey}/comments 201`);

  const relationAdd = await issueWrite(
    "POST",
    `/api/issues/${httpParentKey}/relations`,
    { blocking: httpChildKey },
  );
  assert(
    leg,
    relationAdd.status === 200 &&
      relationAdd.body?.issue?.key === httpParentKey,
    `POST /api/issues/${httpParentKey}/relations returned ${relationAdd.status}: ${truncate(relationAdd.raw)}`,
  );
  await assertOwner(`POST /api/issues/${httpParentKey}/relations 200`);

  const relationRemove = await issueWrite(
    "DELETE",
    `/api/issues/${httpParentKey}/relations/${httpChildKey}`,
  );
  assert(
    leg,
    relationRemove.status === 200 &&
      relationRemove.body?.issue?.key === httpParentKey,
    `DELETE /api/issues/${httpParentKey}/relations/${httpChildKey} returned ${relationRemove.status}: ${truncate(relationRemove.raw)}`,
  );
  await assertOwner(
    `DELETE /api/issues/${httpParentKey}/relations/${httpChildKey} 200`,
  );

  // Block cleared the agent's earlier claim, so claim-next now takes a ready
  // HIE issue over the agent lane; releasing that same issue proves both ends
  // of the queue routes.
  const agentClaim = await issueWrite(
    "POST",
    `/api/claims/next?project=${hierarchyProject}`,
    undefined,
    { authorization: `Bearer ${alphaToken}` },
  );
  assert(
    leg,
    agentClaim.status === 201 &&
      typeof agentClaim.body?.issue?.key === "string" &&
      agentClaim.body.issue.key.startsWith(`${hierarchyProject}-`),
    `POST /api/claims/next (${hierarchyProject}) returned ${agentClaim.status}: ${truncate(agentClaim.raw)}`,
  );
  await assertOwner("POST /api/claims/next 201");
  const agentClaimKey = agentClaim.body.issue.key;

  const agentRelease = await issueWrite(
    "POST",
    `/api/issues/${agentClaimKey}/release`,
    undefined,
    { authorization: `Bearer ${alphaToken}` },
  );
  assert(
    leg,
    agentRelease.status === 200 &&
      agentRelease.body?.issue?.key === agentClaimKey &&
      agentRelease.body?.issue?.status === "todo" &&
      agentRelease.body?.issue?.claimedBy === null,
    `POST /api/issues/${agentClaimKey}/release returned ${agentRelease.status}: ${truncate(agentRelease.raw)}`,
  );
  await assertOwner(`POST /api/issues/${agentClaimKey}/release 200`);

  const issuePatchAfterAgentFlow = await issueWrite(
    "PATCH",
    `/api/issues/${httpChildKey}`,
    { priority: 2 },
  );
  assert(
    leg,
    issuePatchAfterAgentFlow.status === 200 &&
      issuePatchAfterAgentFlow.body?.issue?.priority === 2,
    `PATCH /api/issues/${httpChildKey} after the agent flow returned ${issuePatchAfterAgentFlow.status}: ${truncate(issuePatchAfterAgentFlow.raw)}`,
  );
  await assertOwner(`PATCH /api/issues/${httpChildKey} 200`);

  const commentStartedAt = performance.now();
  const comment = await runCli(databaseUrl, [
    "issue",
    "comment",
    `${PROJECT_KEY}-1`,
    "acceptance sse check",
  ]);
  assert(leg, comment.code === 0, `issue comment exited ${comment.code}: ${describe(comment)}`);
  const commentFinishedAt = performance.now();
  await waitForFrame(
    stream,
    (frame) =>
      frame.event === "issues_changed" &&
      frame.data.trim() === String(projectId) &&
      frame.at >= commentStartedAt,
    leg,
    `issues_changed(${projectId}) after the comment`,
    {
      deadlineAt: commentFinishedAt + SSE_CHANGE_TIMEOUT_MS,
      timeoutMs: SSE_CHANGE_TIMEOUT_MS,
    },
  );

  // B9 static slice: the shell, the HEAD contract, and one real hashed asset.
  // Every request enters through Caddy, so the response bytes plus the
  // request log together prove the app serves the SPA.
  const rootResponse = await fetch(`${baseUrl}/`, {
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, rootResponse.status === 200, `GET / returned ${rootResponse.status}`);
  const rootType = rootResponse.headers.get("content-type") ?? "";
  assert(
    leg,
    rootType === "text/html; charset=utf-8",
    `GET / content-type was ${JSON.stringify(rootType)}`,
  );
  const rootCache = rootResponse.headers.get("cache-control") ?? "";
  assert(
    leg,
    rootCache === "no-cache",
    `GET / cache-control was ${JSON.stringify(rootCache)}`,
  );
  const rootHtml = await rootResponse.text();
  assert(
    leg,
    rootHtml.includes('id="root"'),
    "GET / did not serve the SPA shell",
  );
  const rootLength = String(Buffer.byteLength(rootHtml));
  await assertOwner("GET / 200");

  const headResponse = await fetch(`${baseUrl}/`, {
    method: "HEAD",
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, headResponse.status === 200, `HEAD / returned ${headResponse.status}`);
  const headType = headResponse.headers.get("content-type") ?? "";
  const headCache = headResponse.headers.get("cache-control") ?? "";
  const headLength = headResponse.headers.get("content-length") ?? "";
  assert(
    leg,
    headType === rootType && headCache === rootCache && headLength === rootLength,
    `HEAD / headers were ${JSON.stringify({ "content-type": headType, "cache-control": headCache, "content-length": headLength })}, expected ${JSON.stringify({ "content-type": rootType, "cache-control": rootCache, "content-length": rootLength })}`,
  );
  const headBody = await headResponse.text();
  assert(leg, headBody === "", `HEAD / returned a body of ${headBody.length} chars`);
  await assertOwner("HEAD / 200");

  const assetsDir = resolve(ROOT, "web/dist/assets");
  const assetNames = existsSync(assetsDir)
    ? readdirSync(assetsDir).filter((name) => name.endsWith(".js")).sort()
    : [];
  assert(
    leg,
    assetNames.length > 0,
    "web/dist/assets has no .js bundle; run `npm run build:web` before acceptance",
  );
  const assetName = assetNames[0];
  const assetPath = `/assets/${assetName}`;
  const assetResponse = await fetch(`${baseUrl}${assetPath}`, {
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    assetResponse.status === 200,
    `GET ${assetPath} returned ${assetResponse.status}`,
  );
  const assetType = assetResponse.headers.get("content-type") ?? "";
  assert(
    leg,
    assetType === "text/javascript; charset=utf-8",
    `GET ${assetPath} content-type was ${JSON.stringify(assetType)}`,
  );
  const assetCache = assetResponse.headers.get("cache-control") ?? "";
  assert(
    leg,
    assetCache === "public, max-age=31536000, immutable",
    `GET ${assetPath} cache-control was ${JSON.stringify(assetCache)}`,
  );
  const servedAsset = Buffer.from(await assetResponse.arrayBuffer());
  const localAsset = readFileSync(join(assetsDir, assetName));
  assert(
    leg,
    servedAsset.equals(localAsset),
    `GET ${assetPath} bytes differ from web/dist (${servedAsset.length} served, ${localAsset.length} on disk)`,
  );
  await assertOwner(`GET ${assetPath} 200`);

  const page = await fetch(`${baseUrl}/p/${PROJECT_KEY}`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, page.status === 200, `GET /p/${PROJECT_KEY} returned ${page.status}`);
  const pageType = page.headers.get("content-type") ?? "";
  assert(
    leg,
    pageType.startsWith("text/html"),
    `GET /p/${PROJECT_KEY} content-type was ${JSON.stringify(pageType)}`,
  );
  const html = await page.text();
  assert(
    leg,
    html.includes('id="root"'),
    `GET /p/${PROJECT_KEY} did not serve the SPA shell`,
  );

  const projectsResponse = await fetch(`${baseUrl}/api/projects`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    projectsResponse.status === 200,
    `GET /api/projects returned ${projectsResponse.status}`,
  );
  const projectsBody = await projectsResponse.json();
  const listedProjects = Array.isArray(projectsBody?.projects) ? projectsBody.projects : [];
  const tac = listedProjects.find((project) => project?.key === PROJECT_KEY);
  assert(
    leg,
    tac !== undefined,
    `GET /api/projects omitted ${PROJECT_KEY}: ${JSON.stringify(truncate(JSON.stringify(projectsBody)))}`,
  );
  assert(
    leg,
    tac.status === "in_progress",
    `GET /api/projects ${PROJECT_KEY} status was ${JSON.stringify(tac.status)}`,
  );
  assert(
    leg,
    tac.archivedAt === null,
    `GET /api/projects ${PROJECT_KEY} archivedAt was ${JSON.stringify(tac.archivedAt)}`,
  );
  const doneIssues = issuesBody.issues.filter((issue) => issue.status === "done").length;
  assert(
    leg,
    tac.progress?.total === issuesBody.issues.length && tac.progress?.done === doneIssues,
    `GET /api/projects ${PROJECT_KEY} progress was ${JSON.stringify(tac.progress)}, expected ${issuesBody.issues.length} total and ${doneIssues} done`,
  );

  const projectDetailResponse = await fetch(`${baseUrl}/api/projects/${PROJECT_KEY}`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    projectDetailResponse.status === 200,
    `GET /api/projects/${PROJECT_KEY} returned ${projectDetailResponse.status}`,
  );
  const projectDetailBody = await projectDetailResponse.json();
  assert(
    leg,
    JSON.stringify(projectDetailBody?.project) === JSON.stringify(tac),
    `GET /api/projects/${PROJECT_KEY} returned ${JSON.stringify(truncate(JSON.stringify(projectDetailBody)))}`,
  );
  // The detail shape of /api/projects/*.
  await assertOwner(`GET /api/projects/${PROJECT_KEY} 200`);

  // The features list is the other /api/projects/* shape the gate covers.
  // PROJECT_KEY stays feature-free before the browser leg, so this is a plain
  // empty list and adds no rows the browser's empty-state assertion could see.
  const projectFeaturesResponse = await fetch(
    `${baseUrl}/api/projects/${PROJECT_KEY}/features`,
    { headers: bearer, signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS) },
  );
  assert(
    leg,
    projectFeaturesResponse.status === 200,
    `GET /api/projects/${PROJECT_KEY}/features returned ${projectFeaturesResponse.status}`,
  );
  const projectFeaturesBody = await projectFeaturesResponse.json();
  assert(
    leg,
    Array.isArray(projectFeaturesBody?.features) &&
      projectFeaturesBody.features.length === 0,
    `GET /api/projects/${PROJECT_KEY}/features returned ${JSON.stringify(truncate(JSON.stringify(projectFeaturesBody)))}`,
  );
  await assertOwner(`GET /api/projects/${PROJECT_KEY}/features 200`);

  const projectPatchResponse = await fetch(`${baseUrl}/api/projects/${PROJECT_KEY}`, {
    method: "PATCH",
    headers: { ...bearer, "content-type": "application/json" },
    body: JSON.stringify({ summary: "HTTP summary", status: "planned" }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    projectPatchResponse.status === 200,
    `PATCH /api/projects/${PROJECT_KEY} returned ${projectPatchResponse.status}`,
  );
  const projectPatchBody = await projectPatchResponse.json();
  const patchedProject = projectPatchBody?.project;
  assert(
    leg,
    patchedProject?.summary === "HTTP summary" && patchedProject?.status === "planned",
    `PATCH /api/projects/${PROJECT_KEY} returned ${JSON.stringify(truncate(JSON.stringify(projectPatchBody)))}`,
  );
  assert(
    leg,
    patchedProject?.key === PROJECT_KEY && patchedProject?.name === "Acceptance",
    `PATCH /api/projects/${PROJECT_KEY} changed key/name to ${JSON.stringify({
      key: patchedProject?.key,
      name: patchedProject?.name,
    })}`,
  );
  await assertOwner(`PATCH /api/projects/${PROJECT_KEY} 200`);

  const projectCreateResponse = await fetch(`${baseUrl}/api/projects`, {
    method: "POST",
    headers: { ...bearer, "content-type": "application/json" },
    body: JSON.stringify({ key: "OPS", name: "Operations" }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    projectCreateResponse.status === 201,
    `POST /api/projects returned ${projectCreateResponse.status}`,
  );
  const projectCreateBody = await projectCreateResponse.json();
  assert(
    leg,
    projectCreateBody?.project?.key === "OPS" &&
      projectCreateBody?.project?.name === "Operations" &&
      projectCreateBody?.project?.status === "planned" &&
      projectCreateBody?.project?.archivedAt === null &&
      projectCreateBody?.project?.progress?.total === 0,
    `POST /api/projects returned ${JSON.stringify(truncate(JSON.stringify(projectCreateBody)))}`,
  );
  await assertOwner("POST /api/projects 201");

  const opsIssue = await runCli(databaseUrl, [
    "issue",
    "add",
    "OPS",
    "Archived queue probe",
    "--status",
    "todo",
  ]);
  assert(
    leg,
    opsIssue.code === 0,
    `issue add OPS exited ${opsIssue.code}: ${describe(opsIssue)}`,
  );

  const opsArchiveResponse = await fetch(`${baseUrl}/api/projects/OPS`, {
    method: "PATCH",
    headers: { ...bearer, "content-type": "application/json" },
    body: JSON.stringify({ archived: true }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    opsArchiveResponse.status === 200,
    `PATCH /api/projects/OPS returned ${opsArchiveResponse.status}`,
  );
  const opsArchiveBody = await opsArchiveResponse.json();
  assert(
    leg,
    typeof opsArchiveBody?.project?.archivedAt === "string",
    `PATCH /api/projects/OPS archivedAt was ${JSON.stringify(truncate(JSON.stringify(opsArchiveBody)))}`,
  );
  await assertOwner("PATCH /api/projects/OPS 200");

  const readyAllResponse = await fetch(`${baseUrl}/api/ready`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    readyAllResponse.status === 200,
    `GET /api/ready returned ${readyAllResponse.status}`,
  );
  const readyAllBody = await readyAllResponse.json();
  const readyKeys = Array.isArray(readyAllBody?.ready)
    ? readyAllBody.ready.map((issue) => String(issue?.key ?? ""))
    : [];
  assert(
    leg,
    !readyKeys.some((key) => key.startsWith("OPS-")),
    `GET /api/ready listed archived-project issues: ${JSON.stringify(truncate(JSON.stringify(readyAllBody)))}`,
  );
  // The query string is dropped from both logs, so this line covers /api/ready
  // and /api/ready?project=... alike.
  await assertOwner("GET /api/ready 200");

  const readyOpsResponse = await fetch(`${baseUrl}/api/ready?project=OPS`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    readyOpsResponse.status === 200,
    `GET /api/ready?project=OPS returned ${readyOpsResponse.status}`,
  );
  const readyOpsBody = await readyOpsResponse.json();
  assert(
    leg,
    Array.isArray(readyOpsBody?.ready) && readyOpsBody.ready.length === 0,
    `GET /api/ready?project=OPS returned ${JSON.stringify(truncate(JSON.stringify(readyOpsBody)))}`,
  );

  const activeProjectsResponse = await fetch(`${baseUrl}/api/projects`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    activeProjectsResponse.status === 200,
    `GET /api/projects after OPS archive returned ${activeProjectsResponse.status}`,
  );
  const activeProjectsBody = await activeProjectsResponse.json();
  const activeKeys = Array.isArray(activeProjectsBody?.projects)
    ? activeProjectsBody.projects.map((project) => project?.key)
    : [];
  assert(
    leg,
    activeKeys.includes(PROJECT_KEY) && !activeKeys.includes("OPS"),
    `GET /api/projects listed ${JSON.stringify(activeKeys)}, expected ${PROJECT_KEY} without OPS`,
  );

  const allProjectsResponse = await fetch(`${baseUrl}/api/projects?includeArchived=true`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    allProjectsResponse.status === 200,
    `GET /api/projects?includeArchived=true returned ${allProjectsResponse.status}`,
  );
  const allProjectsBody = await allProjectsResponse.json();
  const allKeys = Array.isArray(allProjectsBody?.projects)
    ? allProjectsBody.projects.map((project) => project?.key)
    : [];
  assert(
    leg,
    allKeys.includes(PROJECT_KEY) && allKeys.includes("OPS"),
    `GET /api/projects?includeArchived=true listed ${JSON.stringify(allKeys)}, expected ${PROJECT_KEY} and OPS`,
  );

  // DELETE removes a project and everything it owned; the same key is free again.
  const tempCreateResponse = await fetch(`${baseUrl}/api/projects`, {
    method: "POST",
    headers: { ...bearer, "content-type": "application/json" },
    body: JSON.stringify({ key: "TMP", name: "Temporary" }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    tempCreateResponse.status === 201,
    `POST /api/projects TMP returned ${tempCreateResponse.status}`,
  );
  await assertOwner("POST /api/projects 201");
  const tempIssue = await runCli(databaseUrl, ["issue", "add", "TMP", "Doomed task"]);
  assert(
    leg,
    tempIssue.code === 0,
    `issue add TMP exited ${tempIssue.code}: ${describe(tempIssue)}`,
  );
  const tempFeature = await postFeature("TMP", { title: "Doomed feature" });
  assert(
    leg,
    tempFeature.status === 201 && tempFeature.body?.feature?.number === 1,
    `POST /api/projects/TMP/features returned ${tempFeature.status}: ${truncate(tempFeature.raw)}`,
  );
  await assertOwner("POST /api/projects/TMP/features 201");

  const tempDeleteResponse = await fetch(`${baseUrl}/api/projects/TMP`, {
    method: "DELETE",
    headers: { ...bearer, "content-type": "application/json" },
    body: JSON.stringify({ confirmKey: "TMP" }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    tempDeleteResponse.status === 204,
    `DELETE /api/projects/TMP returned ${tempDeleteResponse.status}`,
  );
  await assertOwner("DELETE /api/projects/TMP 204");

  const deletedProjectResponse = await fetch(`${baseUrl}/api/projects/TMP`, {
    headers: bearer,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    deletedProjectResponse.status === 404,
    `GET /api/projects/TMP after delete returned ${deletedProjectResponse.status}`,
  );
  const deletedIssue = await issueDetail(baseUrl, bearer, "TMP-1");
  assert(
    leg,
    deletedIssue.status === 404,
    `GET /api/issues/TMP-1 after delete returned ${deletedIssue.status}`,
  );
  const deletedFeatureList = await fetch(
    `${baseUrl}/api/projects/TMP/features`,
    { headers: bearer, signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS) },
  );
  assert(
    leg,
    deletedFeatureList.status === 404,
    `GET /api/projects/TMP/features after delete returned ${deletedFeatureList.status}`,
  );
  const tempRecreateResponse = await fetch(`${baseUrl}/api/projects`, {
    method: "POST",
    headers: { ...bearer, "content-type": "application/json" },
    body: JSON.stringify({ key: "TMP", name: "Temporary again" }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    tempRecreateResponse.status === 201,
    `POST /api/projects TMP after delete returned ${tempRecreateResponse.status}`,
  );
  await assertOwner("POST /api/projects 201");
  const tempReDeleteResponse = await fetch(`${baseUrl}/api/projects/TMP`, {
    method: "DELETE",
    headers: { ...bearer, "content-type": "application/json" },
    body: JSON.stringify({ confirmKey: "TMP" }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    tempReDeleteResponse.status === 204,
    `DELETE /api/projects/TMP again returned ${tempReDeleteResponse.status}`,
  );
  await assertOwner("DELETE /api/projects/TMP 204");

  // The SSE stream opened with `cookiePair` stays live through logout, so its
  // state is captured first and the cleanup below is still asserted.
  const streamFailure = stream.failure;

  // CRV-41: logout revokes the session server-side and clears the cookie. It
  // runs after every cookie-dependent assertion above (the feature reads still
  // authenticate with `cookiePair`), so the revocation cannot strand a later
  // leg, and the SSE stream opened with that cookie is only closed below.
  const logout = await fetch(`${baseUrl}/api/session`, {
    method: "DELETE",
    headers: { cookie: cookiePair },
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(leg, logout.status === 204, `DELETE /api/session returned ${logout.status}`);
  const logoutBody = await logout.text();
  assert(
    leg,
    logoutBody === "",
    `DELETE /api/session body was ${JSON.stringify(truncate(logoutBody))}`,
  );
  const clearedCookie = logout.headers.get("set-cookie");
  assert(
    leg,
    clearedCookie === "curved_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0",
    `DELETE /api/session set-cookie was ${JSON.stringify(clearedCookie)}`,
  );
  await assertOwner("DELETE /api/session 204");

  // The revoked cookie must no longer authenticate. Reads may be served by
  // either app depending on the run, so only the rejection shape is asserted.
  const revoked = await fetch(`${baseUrl}/api/me`, {
    headers: { cookie: cookiePair },
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  assert(
    leg,
    revoked.status === 401,
    `GET /api/me with the revoked cookie returned ${revoked.status}`,
  );
  const revokedBody = await revoked.json();
  assert(
    leg,
    revokedBody?.error?.code === "not_authenticated",
    `GET /api/me with the revoked cookie returned ${JSON.stringify(truncate(JSON.stringify(revokedBody)))}`,
  );

  await closeSseStream(stream);
  assert(
    leg,
    streamFailure === null,
    `SSE stream failed: ${streamFailure instanceof Error ? streamFailure.message : String(streamFailure)}`,
  );
}

async function issueDetail(baseUrl, headers, key) {
  const response = await fetch(`${baseUrl}/api/issues/${key}`, {
    headers,
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  return { status: response.status, body: await response.json() };
}

async function webhookLeg(server, databaseUrl) {
  const leg = "webhook";
  const { baseUrl, uiToken, webhookSecret, logs } = server;
  const bearer = { authorization: `Bearer ${uiToken}` };
  const assertOwner = (expected) => assertAppOwner(leg, expected, logs);

  const agent = await runCli(databaseUrl, ["agent", "add", "beta"]);
  assert(leg, agent.code === 0, `agent add beta exited ${agent.code}: ${describe(agent)}`);
  const tokenMatch = /^token: (crv_\S+)$/m.exec(agent.stdout);
  assert(leg, tokenMatch !== null, `agent add beta printed no token: ${JSON.stringify(agent.stdout)}`);
  const betaToken = tokenMatch[1];

  expectStdout(
    leg,
    await runCli(databaseUrl, [
      "issue",
      "add",
      PROJECT_KEY,
      "Webhook task",
      "--status",
      "todo",
    ]),
    "issue add webhook",
    `created issue ${PROJECT_KEY}-2 (Webhook task)\n`,
  );

  expectStdout(
    leg,
    await runCli(databaseUrl, ["claim", PROJECT_KEY], betaToken),
    "claim as beta",
    `claimed ${PROJECT_KEY}-2\n`,
  );

  const payload = {
    action: "opened",
    number: 7,
    pull_request: {
      number: 7,
      title: `${PROJECT_KEY}-2 acceptance`,
      merged: false,
      head: { ref: `${PROJECT_KEY}-2-acceptance` },
    },
  };
  const rawBody = JSON.stringify(payload);
  const signature = `sha256=${createHmac("sha256", webhookSecret).update(rawBody).digest("hex")}`;
  const deliver = () =>
    fetch(`${baseUrl}/webhooks/github`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-github-event": "pull_request",
        "x-hub-signature-256": signature,
      },
      body: rawBody,
      signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
    });

  // An unsigned delivery proves the route is live without a signature: the
  // app answers it 401, and its request line proves the edge forwarded it.
  const unsigned = await fetch(`${baseUrl}/webhooks/github`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  const unsignedText = await unsigned.text();
  assert(
    leg,
    unsigned.status === 401,
    `unsigned delivery returned ${unsigned.status}: ${truncate(unsignedText)}`,
  );

  const first = await deliver();
  const firstText = await first.text();
  assert(leg, first.status === 200, `delivery returned ${first.status}: ${truncate(firstText)}`);
  assert(
    leg,
    firstText === '{"ok":true}',
    `delivery body was ${JSON.stringify(truncate(firstText))}`,
  );

  const detail = await issueDetail(baseUrl, bearer, `${PROJECT_KEY}-2`);
  assert(leg, detail.status === 200, `GET /api/issues/${PROJECT_KEY}-2 returned ${detail.status}`);
  assert(
    leg,
    detail.body?.issue?.status === "in_review",
    `issue status was ${JSON.stringify(detail.body?.issue?.status)}`,
  );
  assert(
    leg,
    detail.body?.issue?.claimedBy === "beta",
    `issue claimedBy was ${JSON.stringify(detail.body?.issue?.claimedBy)}, expected the claim to survive the move as "beta"`,
  );
  const gitEvents = (detail.body?.events ?? []).filter((event) => event?.actorType === "git");
  assert(
    leg,
    gitEvents.length === 1,
    `expected one git event, found ${gitEvents.length}`,
  );
  assert(
    leg,
    gitEvents[0].body === "pull request #7 opened",
    `git event body was ${JSON.stringify(gitEvents[0].body)}`,
  );

  const replay = await deliver();
  const replayText = await replay.text();
  assert(leg, replay.status === 200, `replay returned ${replay.status}: ${truncate(replayText)}`);
  assert(
    leg,
    replayText === '{"ok":true,"ignored":true}',
    `replay body was ${JSON.stringify(truncate(replayText))}`,
  );

  const after = await issueDetail(baseUrl, bearer, `${PROJECT_KEY}-2`);
  assert(leg, after.status === 200, `GET /api/issues/${PROJECT_KEY}-2 returned ${after.status}`);
  const replayedGit = (after.body?.events ?? []).filter((event) => event?.actorType === "git");
  assert(
    leg,
    replayedGit.length === 1,
    `replay left ${replayedGit.length} git events, expected 1`,
  );
  assert(
    leg,
    after.body?.issue?.status === "in_review",
    `replay moved the issue to ${JSON.stringify(after.body?.issue?.status)}`,
  );

  // The webhook route is exact: POST on /webhooks/github/ answers the app's
  // constant route 404 instead of entering the webhook branch.
  const trailing = await fetch(`${baseUrl}/webhooks/github/`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  const trailingText = await trailing.text();
  assert(
    leg,
    trailing.status === 404,
    `POST /webhooks/github/ returned ${trailing.status}: ${truncate(trailingText)}`,
  );
  await assertOwner("POST /webhooks/github/ 404");

  // The route is also method-exact: a non-POST request on the webhook path
  // answers route 404 before the secret check.
  const wrongMethod = await fetch(`${baseUrl}/webhooks/github`, {
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  const wrongMethodText = await wrongMethod.text();
  assert(
    leg,
    wrongMethod.status === 404,
    `GET /webhooks/github returned ${wrongMethod.status}: ${truncate(wrongMethodText)}`,
  );
  await assertOwner("GET /webhooks/github 404");

  // Both the signed (200) and unsigned (401) deliveries must appear in the
  // app's request log.
  await assertOwner("POST /webhooks/github 200");
  await assertOwner("POST /webhooks/github 401");
}

/**
 * Seeds backlog rows through the HTTP API so the browser leg's palette has
 * enough results to scroll. These are real rows in the throwaway database, so
 * the UI's own issue fetch picks them up with no browser-side setup.
 */
async function paletteSeedLeg(server) {
  const leg = "palette-seed";
  const { baseUrl, uiToken } = server;
  const headers = {
    authorization: `Bearer ${uiToken}`,
    "content-type": "application/json",
  };
  const created = [];
  // Node's fetch (undici) pools and keeps the connection alive per origin, so
  // the loop reuses one socket instead of opening 24.
  for (let index = 1; index <= PALETTE_FILLER_ISSUES; index += 1) {
    const title = `Palette filler ${index}`;
    const response = await fetch(`${baseUrl}/api/issues`, {
      method: "POST",
      headers,
      body: JSON.stringify({
        project: PROJECT_KEY,
        title,
        status: "backlog",
      }),
      signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
    });
    const raw = await response.text();
    assert(
      leg,
      response.status === 201,
      `POST /api/issues (${title}) returned ${response.status}: ${truncate(raw)}`,
    );
    let body = null;
    try {
      body = JSON.parse(raw);
    } catch {
      body = null;
    }
    const key = body?.issue?.key;
    assert(
      leg,
      typeof key === "string" && key.startsWith(`${PROJECT_KEY}-`),
      `POST /api/issues (${title}) returned no ${PROJECT_KEY} key: ${truncate(raw)}`,
    );
    // The browser leg's palette scroll assertion needs a list that overflows,
    // so every seeded row must land in backlog exactly as asked.
    assert(
      leg,
      body?.issue?.status === "backlog",
      `POST /api/issues (${title}) created status ${JSON.stringify(body?.issue?.status)}`,
    );
    created.push(key);
  }
  assert(
    leg,
    new Set(created).size === created.length,
    `palette seed produced duplicate keys: ${created.join(", ")}`,
  );

  // The browser leg asserts the spec badge and the Done guard. Create the spec
  // and one open child here, then move the spec to in_progress over the human
  // bearer so its detail offers the three-edge control.
  const specResponse = await fetch(`${baseUrl}/api/issues`, {
    method: "POST",
    headers,
    body: JSON.stringify({
      project: PROJECT_KEY,
      title: "Browser acceptance spec",
      spec: true,
    }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  const specRaw = await specResponse.text();
  assert(
    leg,
    specResponse.status === 201,
    `POST /api/issues (spec) returned ${specResponse.status}: ${truncate(specRaw)}`,
  );
  let specBody = null;
  try {
    specBody = JSON.parse(specRaw);
  } catch {
    specBody = null;
  }
  const specKey = specBody?.issue?.key;
  assert(
    leg,
    typeof specKey === "string" &&
      specBody?.issue?.status === "todo" &&
      specBody?.issue?.isSpec === true,
    `spec creation returned ${truncate(specRaw)}`,
  );

  const childResponse = await fetch(`${baseUrl}/api/issues`, {
    method: "POST",
    headers,
    body: JSON.stringify({
      project: PROJECT_KEY,
      title: "Browser spec child",
      parent: specKey,
    }),
    signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
  });
  const childRaw = await childResponse.text();
  assert(
    leg,
    childResponse.status === 201,
    `POST /api/issues (spec child) returned ${childResponse.status}: ${truncate(childRaw)}`,
  );
  let childBody = null;
  try {
    childBody = JSON.parse(childRaw);
  } catch {
    childBody = null;
  }
  const specChildKey = childBody?.issue?.key;
  assert(
    leg,
    typeof specChildKey === "string" && childBody?.issue?.parentKey === specKey,
    `spec child creation returned ${truncate(childRaw)}`,
  );

  const startedResponse = await fetch(
    `${baseUrl}/api/issues/${encodeURIComponent(specKey)}/transition`,
    {
      method: "POST",
      headers,
      body: JSON.stringify({ to: "in_progress" }),
      signal: AbortSignal.timeout(HTTP_REQUEST_TIMEOUT_MS),
    },
  );
  assert(
    leg,
    startedResponse.status === 200,
    `spec transition returned ${startedResponse.status}: ${truncate(await startedResponse.text())}`,
  );

  return {
    fillers: created.length,
    specKey,
    specChildKey,
  };
}

/** Opens a client, runs `work`, and always closes it. */
async function withDatabaseClient(databaseUrl, work) {
  const client = new pg.Client({ connectionString: databaseUrl });
  await client.connect();
  try {
    return await work(client);
  } finally {
    await client.end();
  }
}

/**
 * Seeds the one legacy credential the sign-in-only leg expects. Mirrors the
 * pre-RP-ID row shape: `rp_id` is NULL, so the server must never offer it.
 */
async function seedLegacyPasskey(databaseUrl) {
  const leg = "browser-signin";
  const result = await withDatabaseClient(databaseUrl, (client) =>
    client.query(
      `insert into passkey_credentials
         (id, public_key, counter, transports, device_type, backed_up, nickname, rp_id)
       values ('acceptance-legacy', $1, 0, '{internal}', 'singleDevice', false, 'Old domain', null)`,
      [Buffer.from([9, 9, 9])],
    ),
  );
  assert(
    leg,
    result.rowCount === 1,
    `seeding the legacy passkey inserted ${result.rowCount} rows`,
  );
}

/** Removes the legacy row so the main browser leg sees exactly its own passkey. */
async function removeLegacyPasskey(databaseUrl) {
  const leg = "browser-signin";
  const result = await withDatabaseClient(databaseUrl, (client) =>
    client.query(
      `delete from passkey_credentials where id = $1`,
      [LEGACY_PASSKEY_ID],
    ),
  );
  assert(
    leg,
    result.rowCount === 1,
    `removing the legacy passkey deleted ${result.rowCount} rows`,
  );
}

/**
 * Runs `scripts/acceptance-browser.mjs` in sign-in-only mode: the same browser
 * environment as the main leg plus `ACCEPTANCE_SIGNIN_ONLY=1`, so only the
 * stale-passkey sign-in assertions run.
 */
async function browserSigninLeg(server, databaseUrl) {
  const leg = "browser-signin";
  // Detached for the same reason as the main browser leg: chromium inherits
  // this process group, so a shutdown signal reaches the browser too.
  const child = supervise(
    spawn(process.execPath, ["scripts/acceptance-browser.mjs"], {
      cwd: ROOT,
      env: {
        ...process.env,
        DATABASE_URL: databaseUrl,
        ACCEPTANCE_BASE_URL: server.browserBaseUrl,
        ACCEPTANCE_UI_TOKEN: server.uiToken,
        ACCEPTANCE_PROJECT_KEY: PROJECT_KEY,
        ACCEPTANCE_SIGNIN_ONLY: "1",
      },
      stdio: ["ignore", "inherit", "inherit"],
      detached: true,
    }),
    true,
  );
  const exited = new Promise((resolvePromise, rejectPromise) => {
    child.once("error", rejectPromise);
    child.once("close", (code, signal) => resolvePromise({ code, signal }));
  });
  const result = await exited;
  assert(
    leg,
    result.code === 0,
    `scripts/acceptance-browser.mjs (sign-in only) exited ${result.code}${result.signal === null ? "" : ` (signal ${result.signal})`}`,
  );
}

async function browserLeg(server, databaseUrl, spec) {
  const leg = "browser";
  // Detached so the leg leads its own process group: chromium inherits that
  // group, so one group signal on shutdown reaches the browser too.
  const child = supervise(
    spawn(process.execPath, ["scripts/acceptance-browser.mjs"], {
      cwd: ROOT,
      env: {
        ...process.env,
        DATABASE_URL: databaseUrl,
        ACCEPTANCE_BASE_URL: server.browserBaseUrl,
        ACCEPTANCE_UI_TOKEN: server.uiToken,
        ACCEPTANCE_PROJECT_KEY: PROJECT_KEY,
        ACCEPTANCE_SPEC_KEY: spec.specKey,
        ACCEPTANCE_SPEC_CHILD_KEY: spec.specChildKey,
      },
      stdio: ["ignore", "inherit", "inherit"],
      detached: true,
    }),
    true,
  );
  const exited = new Promise((resolvePromise, rejectPromise) => {
    child.once("error", rejectPromise);
    child.once("close", (code, signal) => resolvePromise({ code, signal }));
  });
  const result = await exited;
  assert(
    leg,
    result.code === 0,
    `scripts/acceptance-browser.mjs exited ${result.code}${result.signal === null ? "" : ` (signal ${result.signal})`}`,
  );
}

function normalizeFailure(error, leg) {
  if (error instanceof AcceptanceFailure) {
    return { leg: error.leg, reason: error.message };
  }
  const reason = error instanceof Error ? error.message : String(error);
  return { leg, reason };
}

/** Everything shutdown needs; filled in by `main` as the gate progresses. */
const gate = {
  currentLeg: "setup",
  keep: false,
  defaultUrl: null,
  adminUrl: null,
  databaseName: null,
  databaseCreated: false,
  before: null,
};

let shuttingDown = false;
let shutdownPromise = null;

/**
 * Drops the throwaway database unless `--keep` asked to keep it. The
 * `databaseCreated` flag flips synchronously, so a signal path and `main`'s
 * `finally` can never drop the same database twice.
 */
async function dropThrowawayDatabase() {
  if (!gate.databaseCreated) {
    return null;
  }
  gate.databaseCreated = false;
  if (gate.keep) {
    log(`acceptance: kept database ${gate.databaseName}`);
    return null;
  }
  try {
    await dropDatabase(gate.adminUrl, gate.databaseName);
    return null;
  } catch (error) {
    return `dropping ${gate.databaseName} failed: ${normalizeFailure(error, gate.currentLeg).reason}`;
  }
}

/**
 * Stops every supervised child, drops the throwaway database, then re-digests
 * the default database. Children stop newest-first, so the browser leg (and
 * chromium with it) dies before the server and long before the database is
 * dropped. Idempotent: the first caller does the work, later callers await the
 * same promise. `main`'s `finally` and the signal handlers both call this.
 */
function shutdown() {
  if (shuttingDown && shutdownPromise !== null) {
    return shutdownPromise;
  }
  shuttingDown = true;
  shutdownPromise = (async () => {
    const cleanupProblems = [];
    for (const [child, detached] of [...supervised.entries()].reverse()) {
      try {
        await stopChild(child, detached);
      } catch (error) {
        cleanupProblems.push(
          `stopping a child process failed: ${normalizeFailure(error, gate.currentLeg).reason}`,
        );
      }
    }

    for (const step of cleanupSteps.splice(0).reverse()) {
      try {
        await step();
      } catch (error) {
        cleanupProblems.push(
          `cleaning up after a child failed: ${normalizeFailure(error, gate.currentLeg).reason}`,
        );
      }
    }

    const dropProblem = await dropThrowawayDatabase();
    if (dropProblem !== null) {
      cleanupProblems.push(dropProblem);
    }

    if (gate.defaultUrl !== null) {
      let after = null;
      try {
        after = await captureDigests(gate.defaultUrl);
      } catch (error) {
        cleanupProblems.push(
          `re-reading the default database digests failed: ${normalizeFailure(error, gate.currentLeg).reason}`,
        );
      }
      if (gate.before !== null && after !== null) {
        const changed = diffDigests(gate.before, after);
        if (changed.length > 0) {
          cleanupProblems.push(`default database rows changed: ${changed.join(", ")}`);
        }
      }
    }

    for (const problem of cleanupProblems) {
      log(`FAIL cleanup: ${problem}`);
    }
    if (cleanupProblems.length > 0) {
      process.exitCode = 1;
    }
  })();
  return shutdownPromise;
}

/**
 * Node exits on SIGINT/SIGTERM without unwinding `finally`, and the server
 * leads its own process group, so the signal path must clean up explicitly:
 * otherwise a detached server, an undropped database, and a temp chromium
 * profile survive the interrupted gate.
 */
async function handleSignal(signal) {
  process.stderr.write(
    `acceptance: received ${signal}, stopping children and cleaning up\n`,
  );
  try {
    await shutdown();
  } catch (error) {
    process.stderr.write(
      `acceptance: cleanup after ${signal} failed: ${normalizeFailure(error, gate.currentLeg).reason}\n`,
    );
  }
  process.exit(1);
}

process.once("SIGINT", () => {
  void handleSignal("SIGINT");
});
process.once("SIGTERM", () => {
  void handleSignal("SIGTERM");
});

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const defaultUrl = defaultDatabaseUrl();
  const databaseName = `${ACCEPTANCE_PREFIX}${process.pid}_${Math.floor(Date.now() / 1000)}`;
  if (!databaseName.startsWith(ACCEPTANCE_PREFIX)) {
    process.stderr.write(`acceptance: refusing database name ${JSON.stringify(databaseName)}\n`);
    process.exit(2);
  }
  const acceptanceUrl = urlWithDatabase(defaultUrl, databaseName);
  const adminUrl = urlWithDatabase(defaultUrl, ADMIN_DATABASE);
  gate.keep = options.keep;
  gate.defaultUrl = defaultUrl;
  gate.adminUrl = adminUrl;
  gate.databaseName = databaseName;

  let failure = null;

  try {
    gate.currentLeg = "database";
    gate.before = await captureDigests(defaultUrl);
    for (const table of gate.before.absent) {
      log(`acceptance: default database has no ${table} table yet, skipping its guard`);
    }
    log(`acceptance: throwaway database ${databaseName}`);
    await createDatabase(adminUrl, databaseName);
    gate.databaseCreated = true;
    if (shuttingDown) {
      // A signal landed while the database was being created and the signal
      // path may already have passed its drop step; drop it here so an
      // interrupted run cannot leave a throwaway database behind.
      const dropProblem = await dropThrowawayDatabase();
      if (dropProblem !== null) {
        log(`FAIL cleanup: ${dropProblem}`);
        process.exitCode = 1;
      }
      throw new AcceptanceFailure(
        "database",
        "interrupted by a signal while preparing the throwaway database",
      );
    }
    const migrated = await execCapture(CLI_BIN, ["migrate"], {
      env: { DATABASE_URL: acceptanceUrl },
      timeoutMs: 120_000,
      echo: true,
    });
    assert(
      "database",
      migrated.code === 0,
      `migrate exited ${migrated.code}: ${describe(migrated)}`,
    );
    pass("database", `created and migrated ${databaseName}`);

    gate.currentLeg = "cli";
    let legChecks = checks;
    const alphaToken = await cliLeg(acceptanceUrl);
    pass(
      "cli",
      `${checks - legChecks} checks: queue lifecycle, busy lines, per-project claim fence, feature plan add/list/move, exit codes`,
    );

    gate.currentLeg = "mcp";
    legChecks = checks;
    await mcpLeg(acceptanceUrl, alphaToken);
    pass("mcp", `${checks - legChecks} checks: ${EXPECTED_MCP_TOOLS.length} tools over NDJSON stdio`);

    gate.currentLeg = "server";
    legChecks = checks;
    const server = await startStack(acceptanceUrl);
    pass(
      "server",
      `app on :${server.appPort}, caddy on ${server.baseUrl} forwarding every path to it`,
    );

    gate.currentLeg = "http+sse";
    legChecks = checks;
    await httpLeg(server, acceptanceUrl, alphaToken);
    pass(
      "http+sse",
      `${checks - legChecks} checks: bearer, session cookie, ready frame, issues_changed, feature routes/cascade, project detail/PATCH/archive/DELETE, issue create/PATCH/labels/unblock, agent transition/comment/relation/block/release/claim-next, request-log coverage for every route family, and logout revocation`,
    );

    gate.currentLeg = "webhook";
    legChecks = checks;
    await webhookLeg(server, acceptanceUrl);
    pass(
      "webhook",
      `${checks - legChecks} checks: opened moved ${PROJECT_KEY}-2 to in_review, replay ignored, exact-path and method-404 request-log coverage`,
    );

    if (!options.skipBrowser) {
      gate.currentLeg = "palette-seed";
      legChecks = checks;
      const paletteSeeded = await paletteSeedLeg(server);
      pass(
        "palette-seed",
        `${checks - legChecks} checks: ${paletteSeeded.fillers} backlog issues plus spec ${paletteSeeded.specKey} and child ${paletteSeeded.specChildKey} created over the human bearer`,
      );

      gate.currentLeg = "browser-signin";
      legChecks = checks;
      await seedLegacyPasskey(acceptanceUrl);
      await browserSigninLeg(server, acceptanceUrl);
      await removeLegacyPasskey(acceptanceUrl);
      pass(
        "browser-signin",
        `${checks - legChecks} checks: stale (null rp_id) passkey hidden behind a disabled button with the domain explanation`,
      );

      gate.currentLeg = "browser";
      legChecks = checks;
      await browserLeg(server, acceptanceUrl, paletteSeeded);
      pass("browser", `${checks - legChecks} checks: scripts/acceptance-browser.mjs exited 0`);
    }
  } catch (error) {
    failure = normalizeFailure(error, gate.currentLeg);
  } finally {
    await shutdown();
  }

  if (failure !== null) {
    log(`FAIL ${failure.leg}: ${failure.reason}`);
    process.exitCode = 1;
  }
  if (process.exitCode === 1) {
    return;
  }
  log(`acceptance: ok (${checks} checks)`);
}

try {
  await main();
} catch (error) {
  process.stderr.write(
    `acceptance: ${error instanceof Error ? error.message : String(error)}\n`,
  );
  process.exitCode = 1;
}
