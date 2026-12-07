import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { resolve } from "node:path";
import { test } from "node:test";
import { existsSync } from "node:fs";
import {
  createEmptyParityDatabase,
  createParityDatabase,
  dropParityDatabase,
  type ParityDatabase,
} from "./lib/db.ts";
import {
  baseEnv,
  cliCommand,
  runCli,
  type CommandSpec,
  type RunResult,
} from "./lib/command.ts";
import { diff, normalizeRawText, normalizeValue } from "./lib/normalize.ts";
import { acceptDifference } from "./lib/divergences.ts";
import {
  canonicalJson,
  dumpDatabase,
  type DatabaseDump,
} from "./lib/table-dump.ts";

const REPO_ROOT = resolve(import.meta.dirname, "..", "..");
const CLI_TIMEOUT_MS = 30_000;

interface StepRecord {
  code: number | null;
  stdout: string;
  stderr: string;
  json: unknown;
}

interface ScenarioStep {
  name: string;
  args: string[];
  record: StepRecord;
}

interface ScenarioRun {
  steps: ScenarioStep[];
}

function tokenFromAgentJson(stdout: string): string {
  const parsed: unknown = JSON.parse(stdout);
  if (parsed === null || typeof parsed !== "object" || !("token" in parsed)) {
    throw new Error("agent add --json did not return a token field");
  }
  const token = parsed.token;
  if (typeof token !== "string" || !/^crv_[A-Za-z0-9_-]{32}$/.test(token)) {
    throw new Error(`agent add --json returned a malformed token: ${String(token)}`);
  }
  return token;
}

/** Parses the alternate CLI selector the same way the shared command lib does. */
function parseArgsList(
  variable: string,
  raw: string | undefined,
  fallback: readonly string[],
): string[] {
  if (raw === undefined || raw.trim() === "") {
    return [...fallback];
  }
  const trimmed = raw.trim();
  if (!trimmed.startsWith("[")) {
    return trimmed.split(/\s+/);
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch (error) {
    throw new Error(
      `${variable} must be a JSON array of strings or a whitespace-separated list`,
      { cause: error },
    );
  }
  if (
    !Array.isArray(parsed) ||
    parsed.some((entry) => typeof entry !== "string")
  ) {
    throw new Error(`${variable} must be a JSON array of strings`);
  }
  return [...parsed];
}

/**
 * The second runner: CURVED_OTHER_CLI_BIN / CURVED_OTHER_CLI_ARGS, so a Rust
 * binary can be plugged in later. Unset means the same CLI as the first runner.
 */
function otherCliCommand(): CommandSpec {
  const rawBin = process.env.CURVED_OTHER_CLI_BIN?.trim();
  const rawArgs = process.env.CURVED_OTHER_CLI_ARGS;
  if ((rawBin === undefined || rawBin === "") && rawArgs === undefined) {
    return cliCommand();
  }
  const fallbackArgs = rawBin === undefined || rawBin === "" ? ["src/composition/cli.ts"] : [];
  return {
    bin: rawBin === undefined || rawBin === "" ? process.execPath : rawBin,
    args: parseArgsList("CURVED_OTHER_CLI_ARGS", rawArgs, fallbackArgs),
  };
}

/** Runs the alternate command spec; the primary path goes through runCli. */
function runCliSpec(
  spec: CommandSpec,
  args: readonly string[],
  env: Record<string, string | undefined>,
): Promise<RunResult> {
  const fullArgs = [...spec.args, ...args];
  const commandText = [spec.bin, ...fullArgs].join(" ");
  const child = spawn(spec.bin, fullArgs, {
    cwd: REPO_ROOT,
    env: baseEnv(env),
    stdio: ["ignore", "pipe", "pipe"],
  });

  const stdout = child.stdout;
  const stderr = child.stderr;
  if (stdout === null || stderr === null) {
    child.kill("SIGKILL");
    return Promise.reject(new Error(`could not capture output from ${commandText}`));
  }

  const { promise, resolve: settle, reject } =
    Promise.withResolvers<RunResult>();
  let out = "";
  let err = "";
  let settled = false;
  // A kill guard for a hung child process, not a sleep: the promise settles on
  // the child's close event, and the timer only bounds that wait.
  const timer = setTimeout(() => {
    if (settled) {
      return;
    }
    settled = true;
    child.kill("SIGKILL");
    reject(new Error(`command timed out after ${CLI_TIMEOUT_MS}ms: ${commandText}`));
  }, CLI_TIMEOUT_MS);

  stdout.setEncoding("utf8");
  stderr.setEncoding("utf8");
  stdout.on("data", (chunk: string) => {
    out += chunk;
  });
  stderr.on("data", (chunk: string) => {
    err += chunk;
  });

  child.once("error", (error) => {
    if (settled) {
      return;
    }
    settled = true;
    clearTimeout(timer);
    reject(new Error(`could not run ${commandText}: ${error.message}`, { cause: error }));
  });
  child.once("close", (code) => {
    if (settled) {
      return;
    }
    settled = true;
    clearTimeout(timer);
    settle({ code, stdout: out, stderr: err });
  });

  return promise;
}

function toRecord(args: readonly string[], result: RunResult): StepRecord {
  const isJson = args.includes("--json");
  const parsed =
    isJson && result.code === 0 ? JSON.parse(result.stdout) : null;
  return {
    code: result.code,
    stdout: normalizeRawText(result.stdout),
    stderr: normalizeRawText(result.stderr),
    json: parsed === null ? null : normalizeValue(parsed),
  };
}

/**
 * The fixed scenario: project and issues, the human and agent reads, a comment,
 * the agent claim/review/release loop, an intentional illegal transition, the
 * feature plan, and the git branch. The reopen between review and release is
 * required because release only accepts a claimed `in_progress` issue.
 */
async function runScenario(
  database: ParityDatabase,
  spec: CommandSpec,
  primary: boolean,
): Promise<ScenarioRun> {
  const env: Record<string, string | undefined> = { DATABASE_URL: database.url };
  const steps: ScenarioStep[] = [];

  const run = async (name: string, args: string[]): Promise<RunResult> => {
    const result = primary
      ? await runCli(args, { env })
      : await runCliSpec(spec, args, env);
    steps.push({ name, args: [...args], record: toRecord(args, result) });
    return result;
  };

  const agent = await run("agent-add", [
    "agent",
    "add",
    "parity-worker",
    "--json",
  ]);
  assert.equal(agent.code, 0, `agent add failed: ${agent.stderr}`);
  const token = tokenFromAgentJson(agent.stdout);
  env.CURVED_AGENT_TOKEN = token;

  await run("project-add", [
    "project",
    "add",
    "TAC",
    "Parity Tracker",
    "--summary",
    "Differential target",
    "--description",
    "Two databases, one scenario.",
    "--priority",
    "2",
  ]);
  await run("issue-add-1", [
    "issue",
    "add",
    "TAC",
    "First parity issue",
    "--description",
    "Exercised by the full agent flow.",
    "--priority",
    "1",
  ]);
  await run("issue-add-2", [
    "issue",
    "add",
    "TAC",
    "Second parity issue",
    "--priority",
    "2",
  ]);
  await run("issue-add-3", [
    "issue",
    "add",
    "TAC",
    "Third parity issue",
    "--description",
    "Stays in the backlog.",
    "--priority",
    "3",
  ]);
  await run("issue-list", ["issue", "list", "TAC"]);
  await run("issue-show", ["issue", "show", "TAC-1", "--json"]);
  await run("issue-comment", [
    "issue",
    "comment",
    "TAC-1",
    "Initial comment from the differential scenario.",
  ]);
  await run("issue-move-todo", ["issue", "move", "TAC-1", "todo"]);
  await run("claim", ["claim", "TAC"]);
  await run("review", ["review", "TAC-1", "Ready for review"]);
  await run("reopen", ["issue", "move", "TAC-1", "in_progress"]);
  await run("release", ["release", "TAC-1"]);
  await run("illegal-move", ["issue", "move", "TAC-2", "done"]);
  await run("feature-add", [
    "feature",
    "add",
    "TAC",
    "Parity plan",
    "--description",
    "First numbered feature.",
  ]);
  await run("feature-list", ["feature", "list", "TAC"]);
  await run("git-branch", ["git-branch", "TAC-1", "--json"]);
  await run("final-list", ["issue", "list", "TAC"]);

  return { steps };
}

const STEP_FIELDS = ["code", "stdout", "stderr", "json"] as const;
type StepField = (typeof STEP_FIELDS)[number];

function fieldText(record: StepRecord, field: StepField): string {
  switch (field) {
    case "code":
      return record.code === null ? "null" : String(record.code);
    case "json":
      return record.json === null ? "" : canonicalJson(record.json);
    default:
      return record[field];
  }
}

/**
 * Compares one step field by field. A difference is permitted only through the
 * checked-in divergence allowlist, so Node-vs-Rust drift stays explicit.
 */
function assertStepMatches(
  expected: ScenarioStep,
  actual: ScenarioStep,
): void {
  assert.deepEqual(expected.args, actual.args, `step ${expected.name} argv changed`);
  for (const field of STEP_FIELDS) {
    const expectedText = fieldText(expected.record, field);
    const actualText = fieldText(actual.record, field);
    if (expectedText === actualText) {
      continue;
    }
    const acceptance = acceptDifference(
      "cli",
      `differential/${expected.name}`,
      field,
      expectedText,
      actualText,
    );
    assert.ok(
      acceptance.accepted,
      `step ${expected.name} field ${field} differs: ${acceptance.reason}\n` +
        `expected: ${expectedText}\nactual: ${actualText}`,
    );
  }
}

function assertDumpsMatch(expected: DatabaseDump, actual: DatabaseDump): void {
  assert.deepEqual(
    expected.tables.map((table) => table.name),
    actual.tables.map((table) => table.name),
    "table set changed",
  );
  const difference = diff(expected.tables, actual.tables);
  assert.equal(difference, null, `table contents differ: ${difference ?? ""}`);
  assert.equal(expected.digest, actual.digest, "database digests differ");
}

test(
  "differential: two parity databases driven by the CLI stay identical",
  { timeout: 180_000 },
  async (t) => {
    const primary = cliCommand();
    const other = otherCliCommand();
    const databaseA = await createParityDatabase("differential_a");
    let databaseB: ParityDatabase | null = null;

    try {
      databaseB = await createParityDatabase("differential_b");

      const runA = await runScenario(databaseA, primary, true);
      const runB = await runScenario(databaseB, other, false);

      assert.equal(runA.steps.length, runB.steps.length, "step count changed");
      assert.deepEqual(
        runA.steps.map((step) => step.name),
        runB.steps.map((step) => step.name),
        "step order changed",
      );
      for (const [index, expected] of runA.steps.entries()) {
        const actual = runB.steps[index];
        assert.ok(actual !== undefined);
        assertStepMatches(expected, actual);
      }

      const illegalMove = runA.steps.find((step) => step.name === "illegal-move");
      assert.ok(illegalMove !== undefined);
      assert.equal(illegalMove.record.code, 1, "illegal move must exit 1");
      assert.match(
        illegalMove.record.stderr,
        /^illegal_transition: issue "TAC-2" cannot move from "backlog" to "done"\n$/,
        "illegal move must report its error type and message",
      );

      const dumpA = await dumpDatabase(databaseA.url);
      const dumpB = await dumpDatabase(databaseB.url);
      assertDumpsMatch(dumpA, dumpB);

      const tableNames = dumpA.tables.map((table) => table.name);
      t.diagnostic(`compared steps: ${runA.steps.map((step) => step.name).join(", ")}`);
      t.diagnostic(`compared tables: ${tableNames.join(", ")}`);
      t.diagnostic(`identical digest: ${dumpA.digest}`);
      for (const required of [
        "agents",
        "issue_events",
        "issues",
        "project_features",
        "projects",
        "schema_migrations",
      ]) {
        assert.ok(tableNames.includes(required), `dump missing ${required}`);
      }

      // Negative assertion: an extra write in one database breaks the digest.
      const mutation = await runCli(
        ["issue", "add", "TAC", "Mutation issue", "--priority", "4"],
        { env: { DATABASE_URL: databaseA.url } },
      );
      assert.equal(mutation.code, 0, `mutation failed: ${mutation.stderr}`);
      const mutated = await dumpDatabase(databaseA.url);
      assert.notEqual(
        mutated.digest,
        dumpB.digest,
        "a mutated database must not keep the shared digest",
      );
      assert.notEqual(
        diff(mutated.tables, dumpB.tables),
        null,
        "the comparator must reject the mutated table contents",
      );
    } finally {
      if (databaseB !== null) {
        await dropParityDatabase(databaseB);
      }
      await dropParityDatabase(databaseA);
    }
  },
);

function runNodeMigration(database: ParityDatabase): Promise<RunResult> {
  const entry = resolve(REPO_ROOT, "src/composition/migrate.ts");
  return new Promise((resolveRun, reject) => {
    const child = spawn(process.execPath, [entry], {
      cwd: REPO_ROOT,
      env: baseEnv({ DATABASE_URL: database.url }),
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk: string) => {
      stderr += chunk;
    });
    child.on("error", reject);
    child.on("close", (code) => {
      resolveRun({ code, stdout, stderr });
    });
  });
}

const NODE_MIGRATION_ENTRY = resolve(REPO_ROOT, "src/composition/migrate.ts");

test(
  "migration output divergence is allowlisted",
  { skip: !existsSync(NODE_MIGRATION_ENTRY) },
  async () => {
    const nodeDatabase = await createEmptyParityDatabase("migrate_node");
    const cliDatabase = await createEmptyParityDatabase("migrate_cli");
    try {
      const nodeResult = await runNodeMigration(nodeDatabase);
      const cliResult = await runCli(["migrate"], {
        env: { DATABASE_URL: cliDatabase.url },
        timeoutMs: CLI_TIMEOUT_MS,
      });
      assert.equal(nodeResult.code, 0, nodeResult.stderr);
      assert.equal(cliResult.code, 0, cliResult.stderr);
      const acceptance = acceptDifference(
        "migration",
        "migrate-output",
        "stdout",
        nodeResult.stdout,
        cliResult.stdout,
      );
      assert.ok(
        acceptance.accepted,
        `migration output must match the allowlisted divergence: ${acceptance.reason}\nnode: ${nodeResult.stdout}\ncli: ${cliResult.stdout}`,
      );
      assert.equal(acceptance.divergence?.authority, "SPEC decision 7");
    } finally {
      await dropParityDatabase(cliDatabase);
      await dropParityDatabase(nodeDatabase);
    }
  },
);
