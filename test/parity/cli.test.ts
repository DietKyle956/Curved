import assert from "node:assert/strict";
import { test } from "node:test";

import { COMMANDS } from "../../src/adapters/cli/help.ts";
import { createPorts } from "../../src/adapters/postgres/ports.ts";
import { createDatabase } from "../../src/adapters/postgres/pool.ts";
import { createAgent } from "../../src/application/agents.ts";
import { createFeature } from "../../src/application/features.ts";
import { createIssue, moveIssue } from "../../src/application/issues.ts";
import type { Ports } from "../../src/application/ports.ts";
import { createProject } from "../../src/application/projects.ts";
import { addRelation } from "../../src/application/relations.ts";
import { runCli } from "./lib/command.ts";
import {
  resetParityDatabase,
  withParityDatabase,
  type ParityDatabase,
} from "./lib/db.ts";
import { acceptDifference } from "./lib/divergences.ts";
import {
  PARITY_UPDATE,
  checkJsonGolden,
  readJsonGolden,
} from "./lib/golden.ts";
import { normalizeJsonText, normalizeRawText } from "./lib/normalize.ts";

/**
 * The CLI golden corpus: every catalog path's help plus the human and `--json`
 * behavior of the verbs, recorded from the Node oracle.
 *
 * Each case starts from a freshly truncated database and seeds through the
 * application layer, so cases are independent and only public surfaces are
 * captured. Human output is compared byte-for-byte after `normalizeRawText`;
 * `--json` output keeps its field order and normalizes only dynamic values.
 */

/** A port that refuses connections, proving a case never opens the database. */
const UNREACHABLE_DATABASE_URL =
  "postgres://curved:curved@127.0.0.1:1/curved_parity_unreachable";

const PORT_MESSAGE =
  'PORT must be an integer between 1 and 65535, got "invalid"';

/** The default command is the Node oracle; any override is another build. */
const NODE_ORACLE =
  process.env.CURVED_CLI_BIN === undefined || process.env.CURVED_CLI_BIN === "";

interface CliStep {
  args: string[];
  env?: Record<string, string>;
  /** Replace the Node uncaught stack with the exact lazy-config message. */
  portCrash?: boolean;
}

interface CliCase {
  id: string;
  seed: string;
  env?: Record<string, string>;
  seedDatabase?: (database: ParityDatabase) => Promise<Record<string, string>>;
  steps: CliStep[];
}

interface GoldenStep {
  argv: string[];
  exit: number | null;
  stdout: string;
  stderr: string;
}

interface GoldenCase {
  id: string;
  seed: string;
  /** Only the catalog case carries the ordered command paths. */
  paths?: string[];
  steps: GoldenStep[];
}

async function withPorts<T>(
  database: ParityDatabase,
  fn: (ports: Ports) => Promise<T>,
): Promise<T> {
  const db = createDatabase(database.url);
  try {
    return await fn(createPorts(db));
  } finally {
    await db.close();
  }
}

/**
 * `agent add --help` documents the token prefix in backticks. The raw
 * normalizer scans any `crv_` as a token and rejects this literal one, so the
 * fixed help literal is shielded, normalized, and restored byte-for-byte.
 */
const HELP_TOKEN_LITERAL = "`crv_`";
const HELP_TOKEN_PLACEHOLDER = "`agent-token-prefix`";

function normalizeCliText(text: string): string {
  const shielded = text.replaceAll(
    HELP_TOKEN_LITERAL,
    HELP_TOKEN_PLACEHOLDER,
  );
  return normalizeRawText(shielded).replaceAll(
    HELP_TOKEN_PLACEHOLDER,
    HELP_TOKEN_LITERAL,
  );
}

function normalizeStdout(stdout: string, args: readonly string[]): string {
  const trimmed = stdout.trimStart();
  const looksJson = trimmed.startsWith("{") || trimmed.startsWith("[");
  if (!args.includes("--json") || !looksJson) {
    return normalizeCliText(stdout);
  }
  return normalizeJsonText(stdout);
}

/**
 * Node validates server-only config eagerly, so an invalid PORT aborts before
 * argument parsing and prints one uncaught `Error:` stack. The harness reduces
 * that stack to the exact message the divergence entry records.
 */
function normalizePortCrash(stderr: string, allowNonNode: boolean): string {
  const line = stderr
    .split("\n")
    .find((entry) => entry.startsWith(`Error: ${PORT_MESSAGE}`));
  if (line === undefined) {
    if (allowNonNode) {
      return normalizeCliText(stderr);
    }
    throw new Error(`unexpected PORT crash output:\n${stderr}`);
  }
  return PORT_MESSAGE;
}

function helpCase(): CliCase {
  return {
    id: "help",
    seed: "no database; every catalog path via `<path> --help`, root is `--help`",
    env: { DATABASE_URL: UNREACHABLE_DATABASE_URL },
    steps: COMMANDS.map((command) => ({
      args:
        command.path.length === 0
          ? ["--help"]
          : [...command.path, "--help"],
    })),
  };
}

const USAGE_ENV = { DATABASE_URL: UNREACHABLE_DATABASE_URL };

function usageBasicsCase(): CliCase {
  return {
    id: "usage-basics",
    seed: "no database; argument resolution fails before any connection",
    env: USAGE_ENV,
    steps: [
      [],
      ["bogus"],
      ["issue", "bogus"],
      ["issue", "bogus", "--help"],
      ["project"],
      ["issue"],
      ["feature"],
      ["agent"],
      ["project", "bogus"],
      ["feature", "bogus"],
      ["agent", "bogus"],
      ["project", "list", "--bogus"],
      ["issue", "list", "--bogus"],
      ["ready", "--bogus"],
    ].map((args) => ({ args })),
  };
}

function usageArgumentsCase(): CliCase {
  return {
    id: "usage-arguments",
    seed: "no database; missing positional arguments in every family",
    env: USAGE_ENV,
    steps: [
      ["project", "add", "TAC"],
      ["project", "show"],
      ["project", "edit"],
      ["project", "archive"],
      ["project", "restore"],
      ["project", "delete", "TAC"],
      ["issue", "add", "TAC"],
      ["issue", "move", "TAC-1"],
      ["issue", "comment", "TAC-1"],
      ["issue", "block", "TAC-1"],
      ["issue", "relate", "TAC-1"],
      ["feature", "add", "TAC"],
      ["feature", "move", "TAC", "1"],
      ["agent", "add"],
      ["review", "TAC-1"],
      ["release"],
      ["git-branch"],
    ].map((args) => ({ args })),
  };
}

function helpResolutionCase(): CliCase {
  return {
    id: "help-resolution",
    seed: "no database; `help <path>`, deepest resolution, and leaf trailing junk",
    env: USAGE_ENV,
    steps: [
      ["help"],
      ["help", "project"],
      ["help", "issue", "move"],
      ["help", "issue", "bogus"],
      ["help", "bogus"],
      ["issue", "move", "--help", "trailing", "junk"],
      ["project", "add", "--help", "extra"],
      ["--json", "--help"],
      ["project", "add", "--json", "--help"],
    ].map((args) => ({ args })),
  };
}

function lazyConfigCase(): CliCase {
  return {
    id: "help-with-invalid-port",
    seed: "valid database, but PORT is rejected eagerly by the Node composition root",
    env: { PORT: "invalid" },
    steps: [
      { args: ["--help"], portCrash: true },
      { args: ["issue", "list"], portCrash: true },
    ],
  };
}

function jsonPositionCase(): CliCase {
  return {
    id: "json-position",
    seed: "project TAC seeded through createProject",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        return {};
      }),
    steps: [
      { args: ["--json", "project", "list"] },
      { args: ["project", "--json", "list"] },
      { args: ["project", "list", "--json"] },
    ],
  };
}

function projectLifecycleCase(): CliCase {
  return {
    id: "project-lifecycle",
    seed: "no seed; add defaults, all flags, edit, clear, archive, restore, delete",
    steps: [
      ["project", "add", "TAC", "Tac"],
      [
        "project",
        "add",
        "ALL",
        "All Flags",
        "--summary",
        "Summary text",
        "--description",
        "Description text",
        "--status",
        "in_progress",
        "--priority",
        "2",
        "--start",
        "2026-01-01",
        "--target",
        "2026-02-01",
      ],
      ["project", "list"],
      ["project", "list", "--all"],
      ["project", "show", "TAC"],
      ["--json", "project", "show", "TAC"],
      [
        "project",
        "edit",
        "TAC",
        "--name",
        "Tac Renamed",
        "--summary",
        "Second summary",
        "--description",
        "Second description",
        "--status",
        "paused",
        "--priority",
        "1",
        "--start",
        "2026-03-01",
        "--target",
        "2026-04-01",
      ],
      ["project", "show", "TAC"],
      [
        "project",
        "edit",
        "TAC",
        "--priority",
        "none",
        "--start",
        "none",
        "--target",
        "none",
      ],
      ["--json", "project", "show", "TAC"],
      ["project", "archive", "TAC"],
      ["project", "list"],
      ["project", "list", "--all"],
      ["project", "restore", "TAC"],
      ["--json", "project", "delete", "TAC", "--yes"],
      ["project", "delete", "TAC", "--yes"],
      ["project", "list", "--all"],
    ].map((args) => ({ args })),
  };
}

function issueAddCase(): CliCase {
  return {
    id: "issue-add",
    seed: "project TAC and agent alice seeded through the application layer",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        const { token } = await createAgent(ports, "alice");
        return { CURVED_AGENT_TOKEN: token };
      }),
    steps: [
      { args: ["issue", "add", "TAC", "First issue"] },
      {
        args: [
          "issue",
          "add",
          "TAC",
          "Child task",
          "--parent",
          "TAC-1",
          "--priority",
          "2",
          "--description",
          "Child body",
        ],
      },
      { args: ["issue", "add", "TAC", "Plan spec", "--spec"] },
      {
        args: [
          "issue",
          "add",
          "TAC",
          "Bad spec",
          "--spec",
          "--status",
          "backlog",
        ],
      },
      { args: ["issue", "add", "TAC", "Agent task", "--as-agent"] },
      {
        args: ["issue", "add", "TAC", "No token", "--as-agent"],
        env: { CURVED_AGENT_TOKEN: "" },
      },
      { args: ["issue", "show", "TAC-2"] },
      { args: ["--json", "issue", "show", "TAC-1"] },
      { args: ["--json", "issue", "add", "TAC", "Json task"] },
    ],
  };
}

function issueLifecycleCase(): CliCase {
  return {
    id: "issue-lifecycle",
    seed: "project TAC with issues TAC-1 and TAC-2 seeded through createIssue",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        await createIssue(ports, { project: "TAC", title: "First task" });
        await createIssue(ports, { project: "TAC", title: "Second task" });
        return {};
      }),
    steps: [
      ["issue", "list"],
      ["issue", "list", "TAC"],
      ["--json", "issue", "list", "TAC"],
      ["issue", "list", "TAC", "--status", "backlog"],
      ["issue", "show", "TAC-001"],
      ["--json", "issue", "show", "TAC-1"],
      [
        "issue",
        "edit",
        "TAC-1",
        "--title",
        "Renamed task",
        "--description",
        "New body",
        "--priority",
        "1",
      ],
      ["issue", "edit", "TAC-1"],
      ["issue", "label", "TAC-1", "bug", "urgent"],
      ["--json", "issue", "label", "TAC-2", "frontend"],
      ["issue", "label", "TAC-1"],
      ["issue", "comment", "TAC-1", "A positional comment"],
      [
        "issue",
        "comment",
        "TAC-1",
        "--body-file",
        "test/parity/fixtures/cli/comment.md",
      ],
      [
        "issue",
        "comment",
        "TAC-1",
        "--body-file",
        "test/parity/fixtures/cli/comment.md",
        "extra",
        "words",
      ],
      ["issue", "show", "TAC-1"],
      ["issue", "spec", "TAC-1"],
      ["issue", "show", "TAC-1"],
      ["issue", "unspec", "TAC-1"],
      ["issue", "move", "TAC-2", "todo"],
      ["issue", "move", "TAC-2", "done"],
      ["--json", "issue", "move", "TAC-2", "in_progress"],
      ["issue", "list", "TAC", "--status", "todo"],
    ].map((args) => ({ args })),
  };
}

function issueRelationsCase(): CliCase {
  return {
    id: "issue-block-relations",
    seed: "TAC-1 claimed by alice through moveIssue; TAC-2 idle",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        await createIssue(ports, {
          project: "TAC",
          title: "Worker task",
          status: "todo",
        });
        await createIssue(ports, { project: "TAC", title: "Other task" });
        const { token } = await createAgent(ports, "alice");
        await moveIssue(ports, {
          key: "TAC-1",
          to: "in_progress",
          actor: "agent",
          agent: "alice",
        });
        return { CURVED_AGENT_TOKEN: token };
      }),
    steps: [
      ["issue", "block", "TAC-1", "Waiting on the API"],
      ["issue", "show", "TAC-1"],
      ["issue", "unblock", "TAC-1"],
      ["issue", "relate", "TAC-1", "TAC-2"],
      ["issue", "relate", "TAC-1", "TAC-2"],
      ["issue", "show", "TAC-1"],
      ["issue", "unrelate", "TAC-1", "TAC-2"],
      ["issue", "unrelate", "TAC-1", "TAC-2"],
      ["--json", "issue", "show", "TAC-1"],
    ].map((args) => ({ args })),
  };
}

function featurePlanCase(): CliCase {
  return {
    id: "feature-plan",
    seed: "project TAC with features F1 and F2 seeded through createFeature",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        await createFeature(ports, { project: "TAC", title: "First feature" });
        await createFeature(ports, {
          project: "TAC",
          title: "Second feature",
          description: "Details",
        });
        return {};
      }),
    steps: [
      ["feature", "add", "TAC", "Third feature"],
      ["feature", "list", "TAC"],
      ["feature", "list", "TAC", "--status", "planned"],
      ["feature", "move", "TAC", "1", "in_progress"],
      ["feature", "move", "TAC", "1", "done"],
      ["feature", "move", "TAC", "1", "planned"],
      ["feature", "move", "TAC", "abc", "in_progress"],
      ["feature", "move", "TAC", "0", "in_progress"],
      ["feature", "move", "TAC", "99", "in_progress"],
      ["--json", "feature", "list", "TAC"],
    ].map((args) => ({ args })),
  };
}

function agentAddCase(): CliCase {
  return {
    id: "agent-add",
    seed: "no seed; alice first, then bob as JSON, then duplicate and bad arity",
    steps: [
      ["agent", "add", "alice"],
      ["--json", "agent", "add", "bob"],
      ["agent", "add", "alice"],
      ["agent", "add", "alice", "extra"],
      ["agent", "add", ""],
    ].map((args) => ({ args })),
  };
}

function readyQueueCase(): CliCase {
  return {
    id: "ready-queue",
    seed: "TAC-1 and TAC-2 todo; TAC-1 blocks TAC-2; agent alice",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        await createIssue(ports, {
          project: "TAC",
          title: "Ready one",
          status: "todo",
        });
        await createIssue(ports, {
          project: "TAC",
          title: "Blocked one",
          status: "todo",
        });
        await addRelation(ports, { blocked: "TAC-2", blocking: "TAC-1" });
        const { token } = await createAgent(ports, "alice");
        return { CURVED_AGENT_TOKEN: token };
      }),
    steps: [
      { args: ["ready"], env: { CURVED_AGENT_TOKEN: "" } },
      { args: ["ready", "--human"] },
      { args: ["ready", "TAC", "--human"] },
      { args: ["--json", "ready", "--human"] },
      { args: ["ready"] },
      { args: ["ready", "TAC"] },
      { args: ["--json", "ready"] },
    ],
  };
}

function claimReviewReleaseCase(): CliCase {
  return {
    id: "claim-review-release",
    seed: "TAC-1/TAC-2/TWO-1 todo; agent alice across two projects",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        await createProject(ports, { key: "TWO", name: "Two" });
        await createIssue(ports, {
          project: "TAC",
          title: "Alpha task",
          status: "todo",
        });
        await createIssue(ports, {
          project: "TAC",
          title: "Beta task",
          status: "todo",
        });
        await createIssue(ports, {
          project: "TWO",
          title: "Other task",
          status: "todo",
        });
        const { token } = await createAgent(ports, "alice");
        return { CURVED_AGENT_TOKEN: token };
      }),
    steps: [
      ["claim"],
      ["claim", "TAC"],
      ["claim", "TWO"],
      ["claim"],
      ["release", "TAC-1"],
      ["claim", "TAC"],
      ["review", "TAC-1", "Ready for review"],
      ["release", "TAC-1"],
      ["release", "TWO-1"],
      ["--json", "claim", "TWO"],
    ].map((args) => ({ args })),
  };
}

function gitBranchCase(): CliCase {
  return {
    id: "git-branch",
    seed: "TAC-1 title whose 60-character slug slice ends in a dash; TAC-2 plain",
    seedDatabase: (database) =>
      withPorts(database, async (ports) => {
        await createProject(ports, { key: "TAC", name: "Tac" });
        await createIssue(ports, {
          project: "TAC",
          title: `${"a".repeat(59)} bbb`,
        });
        await createIssue(ports, {
          project: "TAC",
          title: "Fix login bug",
        });
        return {};
      }),
    steps: [
      ["git-branch", "TAC-1"],
      ["git-branch", "TAC-002"],
      ["--json", "git-branch", "TAC-2"],
      ["git-branch", "TAC-9"],
    ].map((args) => ({ args })),
  };
}

function migrateCase(): CliCase {
  return {
    id: "migrate",
    seed: "empty database; first run applies all 13 versions",
    steps: [
      ["migrate"],
      ["migrate"],
      ["--json", "migrate"],
      ["migrate", "trailing", "args"],
    ].map((args) => ({ args })),
  };
}

async function recordCase(
  database: ParityDatabase,
  cliCase: CliCase,
): Promise<GoldenCase> {
  await resetParityDatabase(database);
  const seeded =
    cliCase.seedDatabase === undefined
      ? {}
      : await cliCase.seedDatabase(database);

  const steps: GoldenStep[] = [];
  for (const step of cliCase.steps) {
    const env: Record<string, string> = {
      DATABASE_URL: database.url,
      CURVED_AGENT_TOKEN: "",
      ...cliCase.env,
      ...seeded,
      ...step.env,
    };
    const result = await runCli(step.args, { env, timeoutMs: 60_000 });
    const stdout = normalizeStdout(result.stdout, step.args);
    const stderr = step.portCrash
      ? normalizePortCrash(result.stderr, !NODE_ORACLE)
      : normalizeCliText(result.stderr);

    steps.push({ argv: step.args, exit: result.code, stdout, stderr });
  }

  return { id: cliCase.id, seed: cliCase.seed, steps };
}

/**
 * Replays the CLI transcript case by case and field by field so the checked-in
 * divergence allowlist can accept only the recorded Node -> other direction for
 * a named case. A container-level diff would fail before the allowlist ran.
 */
function compareCliGoldens(
  expectedCases: readonly GoldenCase[],
  actualCases: readonly GoldenCase[],
): void {
  assert.equal(
    actualCases.length,
    expectedCases.length,
    "CLI golden case count changed",
  );
  for (const [caseIndex, expectedCase] of expectedCases.entries()) {
    const actualCase = actualCases[caseIndex];
    assert.ok(actualCase, `missing CLI golden case at index ${caseIndex}`);
    assert.equal(actualCase.id, expectedCase.id);
    assert.deepEqual(
      actualCase.paths,
      expectedCase.paths,
      `${expectedCase.id}: catalog paths changed`,
    );
    assert.equal(
      actualCase.steps.length,
      expectedCase.steps.length,
      `${expectedCase.id}: step count changed`,
    );
    for (const [stepIndex, expectedStep] of expectedCase.steps.entries()) {
      const actualStep: GoldenStep | undefined =
        actualCase.steps[stepIndex];
      assert.ok(actualStep, `${expectedCase.id}: missing step ${stepIndex}`);
      assert.deepEqual(
        actualStep.argv,
        expectedStep.argv,
        `${expectedCase.id}: step ${stepIndex} argv changed`,
      );
      const fields: Array<[string, string, string]> = [
        ["code", String(expectedStep.exit), String(actualStep.exit)],
        ["stdout", expectedStep.stdout, actualStep.stdout],
        ["stderr", expectedStep.stderr, actualStep.stderr],
      ];
      for (const [field, expectedValue, actualValue] of fields) {
        const acceptance = acceptDifference(
          "cli",
          expectedCase.id,
          field,
          expectedValue,
          actualValue,
        );
        if (!acceptance.accepted) {
          throw new Error(
            `CLI golden mismatch for ${expectedCase.id} step ${stepIndex} (${expectedStep.argv.join(" ")}) field ${field}: ${acceptance.reason ?? "difference not allowlisted"}\n--- expected ---\n${expectedValue}\n--- actual ---\n${actualValue}`,
          );
        }
      }
    }
  }
}

test("CLI golden corpus", async () => {
  const catalogPaths = COMMANDS.map((command) => command.path.join(" "));
  assert.equal(
    new Set(catalogPaths).size,
    catalogPaths.length,
    "COMMANDS must not contain duplicate paths",
  );

  const cases: CliCase[] = [
    helpCase(),
    usageBasicsCase(),
    usageArgumentsCase(),
    helpResolutionCase(),
    lazyConfigCase(),
    jsonPositionCase(),
    projectLifecycleCase(),
    issueAddCase(),
    issueLifecycleCase(),
    issueRelationsCase(),
    featurePlanCase(),
    agentAddCase(),
    readyQueueCase(),
    claimReviewReleaseCase(),
    gitBranchCase(),
  ];

  const golden: GoldenCase[] = [
    {
      id: "catalog",
      seed: "COMMANDS from src/adapters/cli/help.ts",
      paths: catalogPaths,
      steps: [],
    },
  ];

  await withParityDatabase(async (database) => {
    for (const cliCase of cases) {
      golden.push(await recordCase(database, cliCase));
    }
  }, { label: "cli" });

  const migrate = migrateCase();
  await withParityDatabase(async (database) => {
    golden.push(await recordCase(database, migrate));
  }, { label: "cli_migrate", migrate: false });

  if (PARITY_UPDATE) {
    assert.equal(
      NODE_ORACLE,
      true,
      "parity:generate must run against the Node oracle",
    );
    await checkJsonGolden("cli.json", golden);
    return;
  }
  compareCliGoldens(await readJsonGolden<GoldenCase[]>("cli.json"), golden);
});
