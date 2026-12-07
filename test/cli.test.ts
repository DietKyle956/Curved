import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { after, before, beforeEach, test } from "node:test";
import { openTestDatabase, type TestDatabase } from "./helpers/db.ts";
import { createIssue } from "../src/application/issues.ts";
import { setIssueLabels } from "../src/application/labels.ts";
import { createProject } from "../src/application/projects.ts";
import { addRelation } from "../src/application/relations.ts";

const REPO_ROOT = resolve(import.meta.dirname, "..");

let testDb: TestDatabase;

before(async () => {
  testDb = await openTestDatabase();
});

beforeEach(async () => {
  await testDb.reset();
});

after(async () => {
  await testDb.close();
});

interface CliResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

interface TimelineEvent {
  id: number;
  issueId: number;
  kind: string;
  actorType: string;
  fromStatus: string | null;
  toStatus: string | null;
  body: string | null;
  createdAt: string;
}

interface ProjectJson {
  id: number;
  key: string;
  name: string;
  summary: string;
  description: string;
  status: string;
  priority: number | null;
  startDate: string | null;
  targetDate: string | null;
  archivedAt: string | null;
  nextNumber: number;
  createdAt: string;
  updatedAt: string;
  progress: {
    total: number;
    done: number;
    byStatus: Record<string, number>;
  };
}

interface FeatureJson {
  id: number;
  projectId: number;
  projectKey: string;
  number: number;
  title: string;
  description: string;
  status: string;
  allowedTransitions: string[];
  createdAt: string;
  updatedAt: string;
}

interface ShowPayload {
  key: string;
  status: string;
  allowedTransitions: string[];
  priority: number;
  title: string;
  description: string;
  parentId: number | null;
  parentKey: string | null;
  children: Array<{ key: string; title: string; status: string }>;
  labels: string[];
  relations: { blocks: string[]; blockedBy: string[] };
  blockedReason: string | null;
  claimedBy: string | null;
  createdAt: string;
  updatedAt: string;
  events: TimelineEvent[];
}

function runCli(
  args: readonly string[],
  env: NodeJS.ProcessEnv = {},
): Promise<CliResult> {
  const { promise, resolve, reject } = Promise.withResolvers<CliResult>();
  const child = spawn(process.execPath, ["src/composition/cli.ts", ...args], {
    cwd: REPO_ROOT,
    env: {
      ...process.env,
      CURVED_AGENT_TOKEN: "",
      DATABASE_URL: testDb.databaseUrl,
      ...env,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  const out = child.stdout;
  const err = child.stderr;
  if (out === null || err === null) {
    reject(new Error("spawned CLI without piped stdio"));
    return promise;
  }
  out.setEncoding("utf8");
  err.setEncoding("utf8");
  out.on("data", (chunk: string) => {
    stdout += chunk;
  });
  err.on("data", (chunk: string) => {
    stderr += chunk;
  });
  child.on("error", reject);
  child.on("close", (code) => resolve({ code, stdout, stderr }));
  return promise;
}

test("project add --json exits 0 and prints the created project", async () => {
  const result = await runCli(["project", "add", "TAC", "Tac", "--json"]);

  assert.equal(result.code, 0, result.stderr);
  const project = JSON.parse(result.stdout) as {
    key: string;
    name: string;
    nextNumber: number;
    createdAt: string;
  };
  assert.equal(project.key, "TAC");
  assert.equal(project.name, "Tac");
  assert.equal(project.nextNumber, 1);
  assert.equal(new Date(project.createdAt).toISOString(), project.createdAt);
});

test("project list --json returns the created project", async () => {
  const added = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(added.code, 0, added.stderr);

  const result = await runCli(["project", "list", "--json"]);

  assert.equal(result.code, 0, result.stderr);
  const projects = JSON.parse(result.stdout) as Array<{
    key: string;
    name: string;
  }>;
  assert.equal(projects.length, 1);
  assert.equal(projects[0]?.key, "TAC");
  assert.equal(projects[0]?.name, "Tac");
});

test("project add honors --summary, --status, --priority, --start, and --target", async () => {
  const result = await runCli([
    "project",
    "add",
    "TAC",
    "Tac",
    "--summary",
    "Tactical work",
    "--status",
    "in_progress",
    "--priority",
    "2",
    "--start",
    "2026-01-05",
    "--target",
    "2026-12-31",
    "--json",
  ]);

  assert.equal(result.code, 0, result.stderr);
  const project = JSON.parse(result.stdout) as ProjectJson;
  assert.equal(project.key, "TAC");
  assert.equal(project.name, "Tac");
  assert.equal(project.summary, "Tactical work");
  assert.equal(project.description, "");
  assert.equal(project.status, "in_progress");
  assert.equal(project.priority, 2);
  assert.equal(project.startDate, "2026-01-05");
  assert.equal(project.targetDate, "2026-12-31");
  assert.equal(project.archivedAt, null);
  assert.deepEqual(project.progress, {
    total: 0,
    done: 0,
    byStatus: { backlog: 0, todo: 0, in_progress: 0, in_review: 0, done: 0 },
  });
});

test("project show prints JSON and the pinned human block", async () => {
  const added = await runCli(["project", "add", "TAC", "Tac"]);
  assert.equal(added.code, 0, added.stderr);
  assert.equal(added.stdout, "created project TAC (Tac)\n");

  const json = await runCli(["project", "show", "TAC", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const project = JSON.parse(json.stdout) as ProjectJson;
  assert.equal(project.key, "TAC");
  assert.equal(project.name, "Tac");
  assert.equal(project.status, "planned");
  assert.equal(project.summary, "");
  assert.equal(project.description, "");
  assert.equal(project.progress.total, 0);
  assert.equal(project.progress.done, 0);

  const human = await runCli(["project", "show", "TAC"]);
  assert.equal(human.code, 0, human.stderr);
  assert.equal(
    human.stdout,
    [
      "TAC\tTac",
      "status\tplanned",
      "priority\t-",
      "start\t-",
      "target\t-",
      "progress\t0/0",
      "archived\tno",
      "summary\t",
      "description\t",
      "",
    ].join("\n"),
  );
});

test("project list prints the pinned seven-column human row", async () => {
  const added = await runCli(["project", "add", "TAC", "Acceptance"]);
  assert.equal(added.code, 0, added.stderr);

  const result = await runCli(["project", "list"]);

  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stdout, "TAC\tAcceptance\tplanned\t-\t0/0\t-\tno\n");
});

test("project edit updates fields and clears priority and start with none", async () => {
  const added = await runCli([
    "project",
    "add",
    "TAC",
    "Tac",
    "--priority",
    "3",
    "--start",
    "2026-01-05",
  ]);
  assert.equal(added.code, 0, added.stderr);

  const edited = await runCli([
    "project",
    "edit",
    "TAC",
    "--name",
    "Tactical",
    "--summary",
    "Updated",
    "--status",
    "in_progress",
    "--priority",
    "2",
    "--target",
    "2026-12-31",
    "--json",
  ]);
  assert.equal(edited.code, 0, edited.stderr);
  const updated = JSON.parse(edited.stdout) as ProjectJson;
  assert.equal(updated.name, "Tactical");
  assert.equal(updated.summary, "Updated");
  assert.equal(updated.status, "in_progress");
  assert.equal(updated.priority, 2);
  assert.equal(updated.startDate, "2026-01-05");
  assert.equal(updated.targetDate, "2026-12-31");

  const cleared = await runCli([
    "project",
    "edit",
    "TAC",
    "--priority",
    "none",
    "--start",
    "none",
    "--json",
  ]);
  assert.equal(cleared.code, 0, cleared.stderr);
  const after = JSON.parse(cleared.stdout) as ProjectJson;
  assert.equal(after.priority, null);
  assert.equal(after.startDate, null);
  assert.equal(after.name, "Tactical");

  const human = await runCli(["project", "edit", "TAC", "--summary", "Human"]);
  assert.equal(human.code, 0, human.stderr);
  assert.equal(human.stdout, "updated project TAC\n");
});

test("project archive and restore filter the list and print pinned lines", async () => {
  const added = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(added.code, 0, added.stderr);

  const archived = await runCli(["project", "archive", "TAC"]);
  assert.equal(archived.code, 0, archived.stderr);
  assert.equal(archived.stdout, "archived project TAC\n");

  const active = await runCli(["project", "list", "--json"]);
  assert.equal(active.code, 0, active.stderr);
  assert.deepEqual(JSON.parse(active.stdout), []);

  const all = await runCli(["project", "list", "--all", "--json"]);
  assert.equal(all.code, 0, all.stderr);
  const allProjects = JSON.parse(all.stdout) as ProjectJson[];
  assert.equal(allProjects.length, 1);
  assert.equal(allProjects[0]?.key, "TAC");
  assert.notEqual(allProjects[0]?.archivedAt, null);

  const humanAll = await runCli(["project", "list", "--all"]);
  assert.equal(humanAll.code, 0, humanAll.stderr);
  assert.equal(humanAll.stdout, "TAC\tTac\tplanned\t-\t0/0\t-\tyes\n");

  const restored = await runCli(["project", "restore", "TAC"]);
  assert.equal(restored.code, 0, restored.stderr);
  assert.equal(restored.stdout, "restored project TAC\n");

  const after = await runCli(["project", "list", "--json"]);
  assert.equal(after.code, 0, after.stderr);
  const afterProjects = JSON.parse(after.stdout) as ProjectJson[];
  assert.equal(afterProjects.length, 1);
  assert.equal(afterProjects[0]?.archivedAt, null);
});

test("project delete requires --yes, then removes the project and its issues", async () => {
  const added = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const issue = await runCli(["issue", "add", "TAC", "Doomed task", "--json"]);
  assert.equal(issue.code, 0, issue.stderr);
  const issueKey = (JSON.parse(issue.stdout) as { key: string }).key;

  const refused = await runCli(["project", "delete", "TAC"]);
  assert.equal(refused.code, 2);
  assert.match(refused.stderr, /project delete requires --yes/);
  assert.equal(refused.stdout, "");

  const listed = await runCli(["issue", "show", issueKey, "--json"]);
  assert.equal(listed.code, 0, listed.stderr);

  const deleted = await runCli(["project", "delete", "TAC", "--yes", "--json"]);
  assert.equal(deleted.code, 0, deleted.stderr);
  assert.deepEqual(JSON.parse(deleted.stdout), { key: "TAC" });

  const human = await runCli(["project", "delete", "TAC", "--yes"]);
  assert.equal(human.code, 1);
  assert.match(human.stderr, /not_found/);

  const projects = await runCli(["project", "list", "--all", "--json"]);
  assert.equal(projects.code, 0, projects.stderr);
  assert.deepEqual(JSON.parse(projects.stdout), []);

  const goneIssue = await runCli(["issue", "show", issueKey, "--json"]);
  assert.equal(goneIssue.code, 1);
  assert.match(goneIssue.stderr, /not_found/);

  const reused = await runCli(["project", "add", "TAC", "Tac again", "--json"]);
  assert.equal(reused.code, 0, reused.stderr);
});

test("project delete rejects data flags and --yes is rejected elsewhere", async () => {
  const added = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(added.code, 0, added.stderr);

  const rejected = await runCli([
    "project",
    "delete",
    "TAC",
    "--yes",
    "--name",
    "Nope",
  ]);
  assert.equal(rejected.code, 2);
  assert.match(rejected.stderr, /project delete accepts only <KEY> and --yes/);

  const listRejected = await runCli(["project", "list", "--yes"]);
  assert.equal(listRejected.code, 2);
  assert.match(listRejected.stderr, /--yes is only accepted by project delete/);
});

test("project usage errors exit 2 with the usage block", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const unknownFlag = await runCli(["project", "add", "TAC", "Tac", "--bogus"]);
  assert.equal(unknownFlag.code, 2);
  assert.match(unknownFlag.stderr, /unknown option "--bogus"/);
  assert.match(unknownFlag.stderr, /Usage: curved <command> \[options\]/);
  assert.equal(unknownFlag.stdout, "");

  const missingKey = await runCli(["project", "show"]);
  assert.equal(missingKey.code, 2);
  assert.match(missingKey.stderr, /project show requires <KEY>/);
  assert.match(missingKey.stderr, /Usage: curved <command> \[options\]/);
  assert.equal(missingKey.stdout, "");
});

test("per-command --help exits 0 and prints the command's flags", async () => {
  const claim = await runCli(["claim", "--help"]);
  assert.equal(claim.code, 0, claim.stderr);
  assert.match(claim.stdout, /^Usage: curved claim \[PROJECT\]/);
  assert.match(claim.stdout, /\[PROJECT\]\s+optional/);
  assert.ok(claim.stdout.includes("--json"), claim.stdout);
  assert.ok(claim.stdout.includes("-h, --help"), claim.stdout);
  assert.ok(claim.stdout.includes("Documentation: docs/cli.md"), claim.stdout);
  assert.equal(claim.stderr, "");

  const move = await runCli(["issue", "move", "--help"]);
  assert.equal(move.code, 0, move.stderr);
  assert.match(move.stdout, /^Usage: curved issue move <KEY> <status>/);
  assert.match(move.stdout, /<KEY>\s+required/);
  assert.match(move.stdout, /<status>\s+required/);
  for (const flag of ["--body <text>", "--actor", "--agent <name>"]) {
    assert.ok(move.stdout.includes(flag), `missing ${flag} in:\n${move.stdout}`);
  }

  const add = await runCli(["issue", "add", "--help"]);
  assert.equal(add.code, 0, add.stderr);
  assert.match(add.stdout, /^Usage: curved issue add <PROJECT> <title\.\.\.>/);
  for (const flag of [
    "--description <text>",
    "--priority <1-4>",
    "--status <status>",
    "--parent <KEY>",
  ]) {
    assert.ok(add.stdout.includes(flag), `missing ${flag} in:\n${add.stdout}`);
  }
});

test("issue comment --help documents --body-file and --as-agent", async () => {
  const direct = await runCli(["issue", "comment", "--help"]);
  assert.equal(direct.code, 0, direct.stderr);
  assert.match(
    direct.stdout,
    /^Usage: curved issue comment <KEY> \( <body\.\.\.> \| --body-file <path> \)/,
  );
  for (const flag of [
    "--body-file <path>",
    "--as-agent",
    "--actor",
    "--agent <name>",
  ]) {
    assert.ok(direct.stdout.includes(flag), `missing ${flag} in:\n${direct.stdout}`);
  }
  assert.match(direct.stdout, /excludes --actor and --agent/);
  assert.match(direct.stdout, /CURVED_AGENT_TOKEN/);
  assert.equal(direct.stderr, "");

  const viaHelp = await runCli(["help", "issue", "comment"]);
  assert.equal(viaHelp.code, 0, viaHelp.stderr);
  assert.equal(viaHelp.stdout, direct.stdout);
});

test("help resolves the deepest nested command", async () => {
  const nested = await runCli(["project", "edit", "--help"]);
  assert.equal(nested.code, 0, nested.stderr);
  assert.match(nested.stdout, /^Usage: curved project edit <KEY>/);
  assert.ok(nested.stdout.includes("--name <name>"), nested.stdout);

  const viaHelp = await runCli(["help", "project", "edit"]);
  assert.equal(viaHelp.code, 0, viaHelp.stderr);
  assert.equal(viaHelp.stdout, nested.stdout);

  const positional = await runCli(["issue", "move", "TAC-1", "todo", "--help"]);
  assert.equal(positional.code, 0, positional.stderr);
  assert.match(positional.stdout, /^Usage: curved issue move <KEY> <status>/);

  const flagPrecedence = await runCli([
    "issue",
    "add",
    "TAC",
    "Title",
    "--nope",
    "--help",
  ]);
  assert.equal(flagPrecedence.code, 0, flagPrecedence.stderr);
  assert.match(flagPrecedence.stdout, /^Usage: curved issue add <PROJECT> <title\.\.\.>/);

  const group = await runCli(["issue", "-h"]);
  assert.equal(group.code, 0, group.stderr);
  assert.match(group.stdout, /^Usage: curved issue <subcommand>/);
  assert.ok(group.stdout.includes("issue move <KEY> <status>"), group.stdout);
});

test("unknown options and commands still fail with usage", async () => {
  const unknownFlag = await runCli(["claim", "--bogus"]);
  assert.equal(unknownFlag.code, 2);
  assert.match(unknownFlag.stderr, /unknown option "--bogus"/);
  assert.match(unknownFlag.stderr, /Usage: curved <command> \[options\]/);
  assert.equal(unknownFlag.stdout, "");

  const unknownCommand = await runCli(["bogus", "--help"]);
  assert.equal(unknownCommand.code, 2);
  assert.match(unknownCommand.stderr, /unknown command "bogus"/);
  assert.equal(unknownCommand.stdout, "");

  const unknownSubcommand = await runCli(["issue", "bogus", "--help"]);
  assert.equal(unknownSubcommand.code, 2);
  assert.match(unknownSubcommand.stderr, /unknown command "issue bogus"/);
  assert.equal(unknownSubcommand.stdout, "");
});

test("a duplicate project add exits 1 with a duplicate error on stderr", async () => {
  const first = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(first.code, 0, first.stderr);

  const result = await runCli(["project", "add", "TAC", "Tac", "--json"]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^duplicate: /);
  assert.equal(result.stdout, "");
});

test("issue add --json prints the created issue", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const result = await runCli([
    "issue",
    "add",
    "TAC",
    "Fix",
    "the",
    "flux",
    "capacitor",
    "--json",
  ]);

  assert.equal(result.code, 0, result.stderr);
  const issue = JSON.parse(result.stdout) as {
    key: string;
    projectKey: string;
    number: number;
    title: string;
    status: string;
    priority: number;
    description: string;
    parentId: number | null;
    parentKey: string | null;
    blockedReason: string | null;
    claimedBy: string | null;
    createdAt: string;
    updatedAt: string;
  };
  assert.equal(issue.key, "TAC-1");
  assert.equal(issue.projectKey, "TAC");
  assert.equal(issue.number, 1);
  assert.equal(issue.title, "Fix the flux capacitor");
  assert.equal(issue.status, "backlog");
  assert.equal(issue.priority, 3);
  assert.equal(issue.description, "");
  assert.equal(issue.parentId, null);
});

test("issue add honors --description, --priority, and --status", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const result = await runCli([
    "issue",
    "add",
    "TAC",
    "Ship",
    "it",
    "--description",
    "Detailed notes",
    "--priority",
    "1",
    "--status",
    "todo",
    "--json",
  ]);

  assert.equal(result.code, 0, result.stderr);
  const issue = JSON.parse(result.stdout) as {
    key: string;
    title: string;
    description: string;
    priority: number;
    status: string;
  };
  assert.equal(issue.key, "TAC-1");
  assert.equal(issue.title, "Ship it");
  assert.equal(issue.description, "Detailed notes");
  assert.equal(issue.priority, 1);
  assert.equal(issue.status, "todo");
});

test("issue list --json returns created issues, with and without a project filter", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "First", "issue", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const all = await runCli(["issue", "list", "--json"]);
  assert.equal(all.code, 0, all.stderr);
  const allIssues = JSON.parse(all.stdout) as Array<{ key: string }>;
  assert.equal(allIssues.length, 1);
  assert.equal(allIssues[0]?.key, "TAC-1");

  const filtered = await runCli(["issue", "list", "TAC", "--json"]);
  assert.equal(filtered.code, 0, filtered.stderr);
  const filteredIssues = JSON.parse(filtered.stdout) as Array<{ key: string }>;
  assert.equal(filteredIssues.length, 1);
  assert.equal(filteredIssues[0]?.key, "TAC-1");
});

test("issue show resolves padded keys to the canonical form", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "First", "issue", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const result = await runCli(["issue", "show", "TAC-001", "--json"]);

  assert.equal(result.code, 0, result.stderr);
  const issue = JSON.parse(result.stdout) as { key: string; number: number };
  assert.equal(issue.key, "TAC-1");
  assert.equal(issue.number, 1);
});

test("issue show of an unknown key exits 1 with a not_found error", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const result = await runCli(["issue", "show", "TAC-99", "--json"]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^not_found: /);
  assert.equal(result.stdout, "");
});

test("issue add into a missing project exits 1 with a not_found error", async () => {
  const result = await runCli(["issue", "add", "NOPE", "Orphan", "issue", "--json"]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^not_found: /);
  assert.equal(result.stdout, "");
});

test("issue add without a title exits 2 with the usage block", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const result = await runCli(["issue", "add", "TAC"]);

  assert.equal(result.code, 2);
  assert.match(result.stderr, /Usage: curved <command> \[options\]/);
  assert.equal(result.stdout, "");
});

test("issue add, list, and show print the pinned human formats", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const added = await runCli([
    "issue",
    "add",
    "TAC",
    "Fix the flux capacitor",
    "--description",
    "Needs 1.21 GW",
  ]);
  assert.equal(added.code, 0, added.stderr);
  assert.equal(added.stdout, "created issue TAC-1 (Fix the flux capacitor)\n");

  const listed = await runCli(["issue", "list", "TAC"]);
  assert.equal(listed.code, 0, listed.stderr);
  assert.equal(listed.stdout, "TAC-1\tbacklog\t3\tFix the flux capacitor\t-\t-\n");

  const json = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const issue = JSON.parse(json.stdout) as {
    createdAt: string;
    updatedAt: string;
    events: Array<{ id: number; kind: string; actorType: string; createdAt: string }>;
  };
  const [createdEvent] = issue.events;
  assert.ok(createdEvent, "expected a created event in the show payload");

  const shown = await runCli(["issue", "show", "TAC-1"]);
  assert.equal(shown.code, 0, shown.stderr);
  assert.equal(
    shown.stdout,
    [
      "key: TAC-1",
      "status: backlog",
      "spec: no",
      "priority: 3",
      "title: Fix the flux capacitor",
      "description: Needs 1.21 GW",
      "parent: -",
      "children: 0",
      "labels: -",
      "blocks: -",
      "blocked_by: -",
      "blocked_reason: -",
      "claimed_by: -",
      `created_at: ${issue.createdAt}`,
      `updated_at: ${issue.updatedAt}`,
      "",
      "timeline:",
      `${createdEvent.id}\t${createdEvent.kind}\t${createdEvent.actorType}\t${createdEvent.createdAt}\t-`,
      "",
    ].join("\n"),
  );
});

test("issue add --spec, issue spec, issue unspec, and the sixth list field", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const added = await runCli([
    "issue",
    "add",
    "TAC",
    "Spec plan",
    "--spec",
    "--json",
  ]);
  assert.equal(added.code, 0, added.stderr);
  const spec = JSON.parse(added.stdout) as {
    key: string;
    status: string;
    isSpec: boolean;
  };
  assert.equal(spec.status, "todo");
  assert.equal(spec.isSpec, true);

  const listed = await runCli(["issue", "list", "TAC"]);
  assert.equal(listed.code, 0, listed.stderr);
  assert.equal(listed.stdout, `${spec.key}\ttodo\t3\tSpec plan\t-\tspec\n`);

  const shown = await runCli(["issue", "show", spec.key]);
  assert.equal(shown.code, 0, shown.stderr);
  assert.ok(shown.stdout.includes("\nspec: yes\n"), shown.stdout);

  const unmarked = await runCli(["issue", "unspec", spec.key]);
  assert.equal(unmarked.code, 0, unmarked.stderr);
  assert.equal(unmarked.stdout, `unmarked ${spec.key} as a spec\n`);

  const afterUnmark = await runCli(["issue", "list", "TAC"]);
  assert.equal(afterUnmark.stdout, `${spec.key}\ttodo\t3\tSpec plan\t-\t-\n`);

  const marked = await runCli(["issue", "spec", spec.key]);
  assert.equal(marked.code, 0, marked.stderr);
  assert.equal(marked.stdout, `marked ${spec.key} as a spec\n`);

  const badStatus = await runCli([
    "issue",
    "add",
    "TAC",
    "Not todo",
    "--spec",
    "--status",
    "backlog",
  ]);
  assert.equal(badStatus.code, 1);
  assert.match(badStatus.stderr, /^validation: /);
});

test("issue show renders the parent key and direct children", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const parent = await runCli(["issue", "add", "TAC", "Parent"]);
  assert.equal(parent.code, 0, parent.stderr);
  assert.equal(parent.stdout, "created issue TAC-1 (Parent)\n");

  const child = await runCli(["issue", "add", "TAC", "Child", "--parent", "TAC-1"]);
  assert.equal(child.code, 0, child.stderr);
  assert.equal(child.stdout, "created issue TAC-2 (Child)\n");

  const childShow = await runCli(["issue", "show", "TAC-2"]);
  assert.equal(childShow.code, 0, childShow.stderr);
  assert.ok(childShow.stdout.includes("\nparent: TAC-1\n"), childShow.stdout);
  assert.ok(childShow.stdout.includes("\nchildren: 0\n"), childShow.stdout);

  const parentShow = await runCli(["issue", "show", "TAC-1"]);
  assert.equal(parentShow.code, 0, parentShow.stderr);
  assert.ok(parentShow.stdout.includes("\nparent: -\n"), parentShow.stdout);
  assert.match(parentShow.stdout, /\nchildren: 1\n  TAC-2\tbacklog\tChild\n/);

  const json = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const payload = JSON.parse(json.stdout) as ShowPayload;
  assert.equal(payload.parentKey, null);
  assert.deepEqual(payload.children, [
    { key: "TAC-2", title: "Child", status: "backlog" },
  ]);

  const childJson = await runCli(["issue", "show", "TAC-2", "--json"]);
  assert.equal(childJson.code, 0, childJson.stderr);
  const childPayload = JSON.parse(childJson.stdout) as ShowPayload;
  assert.equal(childPayload.parentKey, "TAC-1");
  assert.deepEqual(childPayload.children, []);
});

test("issue comment then issue show render the comment in human and JSON form", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const commented = await runCli(["issue", "comment", "TAC-1", "  Looks", "good  "]);
  assert.equal(commented.code, 0, commented.stderr);
  assert.equal(commented.stderr, "");
  assert.equal(commented.stdout, "commented on TAC-1 as human\n");

  const json = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const payload = JSON.parse(json.stdout) as ShowPayload;
  assert.equal(payload.key, "TAC-1");
  assert.equal(payload.events.length, 2);

  const [createdEvent, commentEvent] = payload.events;
  assert.ok(createdEvent, "expected a created event in the timeline");
  assert.ok(commentEvent, "expected a comment event in the timeline");
  assert.equal(createdEvent.kind, "created");
  assert.equal(commentEvent.kind, "comment");
  assert.equal(commentEvent.issueId, createdEvent.issueId);
  assert.ok(commentEvent.id > createdEvent.id);
  assert.equal(commentEvent.actorType, "human");
  assert.equal(commentEvent.fromStatus, null);
  assert.equal(commentEvent.toStatus, null);
  assert.equal(commentEvent.body, "Looks good");
  assert.equal(new Date(commentEvent.createdAt).toISOString(), commentEvent.createdAt);

  const shown = await runCli(["issue", "show", "TAC-1"]);
  assert.equal(shown.code, 0, shown.stderr);
  assert.equal(
    shown.stdout,
    [
      "key: TAC-1",
      "status: backlog",
      "spec: no",
      "priority: 3",
      "title: Comment target",
      "description: ",
      "parent: -",
      "children: 0",
      "labels: -",
      "blocks: -",
      "blocked_by: -",
      "blocked_reason: -",
      "claimed_by: -",
      `created_at: ${payload.createdAt}`,
      `updated_at: ${payload.updatedAt}`,
      "",
      "timeline:",
      `${createdEvent.id}\tcreated\thuman\t${createdEvent.createdAt}\t-`,
      `${commentEvent.id}\tcomment\thuman\t${commentEvent.createdAt}\tLooks good`,
      "",
    ].join("\n"),
  );
});

test("issue show renders labels and relations seeded through the service layer", async () => {
  await createProject(testDb.ports, { key: "TAC", name: "Tac" });
  await createIssue(testDb.ports, { project: "TAC", title: "Blocked work" });
  await createIssue(testDb.ports, { project: "TAC", title: "Blocking work" });
  await setIssueLabels(testDb.ports, { key: "TAC-1", labels: ["ui", "bug"] });
  await addRelation(testDb.ports, { blocked: "TAC-1", blocking: "TAC-2" });

  const blocked = await runCli(["issue", "show", "TAC-1"]);
  assert.equal(blocked.code, 0, blocked.stderr);
  assert.ok(blocked.stdout.includes("\nlabels: bug, ui\n"), blocked.stdout);
  assert.ok(blocked.stdout.includes("\nblocks: -\n"), blocked.stdout);
  assert.ok(blocked.stdout.includes("\nblocked_by: TAC-2\n"), blocked.stdout);

  const blocking = await runCli(["issue", "show", "TAC-2"]);
  assert.equal(blocking.code, 0, blocking.stderr);
  assert.ok(blocking.stdout.includes("\nlabels: -\n"), blocking.stdout);
  assert.ok(blocking.stdout.includes("\nblocks: TAC-1\n"), blocking.stdout);
  assert.ok(blocking.stdout.includes("\nblocked_by: -\n"), blocking.stdout);

  const json = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const payload = JSON.parse(json.stdout) as ShowPayload;
  assert.deepEqual(payload.labels, ["bug", "ui"]);
  assert.deepEqual(payload.relations, { blocks: [], blockedBy: ["TAC-2"] });
});

test("issue relate and unrelate record human relation events idempotently", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const blocked = await runCli(["issue", "add", "TAC", "Blocked work", "--json"]);
  assert.equal(blocked.code, 0, blocked.stderr);
  const blocking = await runCli(["issue", "add", "TAC", "Blocking work", "--json"]);
  assert.equal(blocking.code, 0, blocking.stderr);

  const added = await runCli(["issue", "relate", "TAC-1", "TAC-2", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const related = JSON.parse(added.stdout) as ShowPayload;
  assert.equal(related.key, "TAC-1");
  assert.deepEqual(related.relations, { blocks: [], blockedBy: ["TAC-2"] });

  const shown = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(shown.code, 0, shown.stderr);
  const payload = JSON.parse(shown.stdout) as ShowPayload;
  const relationEvents = payload.events.filter(
    (event) => event.kind === "relation",
  );
  assert.equal(relationEvents.length, 1);
  assert.equal(relationEvents[0]?.actorType, "human");
  assert.equal(relationEvents[0]?.fromStatus, null);
  assert.equal(relationEvents[0]?.toStatus, null);
  assert.deepEqual(JSON.parse(relationEvents[0]?.body ?? ""), {
    blocking: "TAC-2",
    blocked: "TAC-1",
  });

  const duplicate = await runCli(["issue", "relate", "TAC-1", "TAC-2"]);
  assert.equal(duplicate.code, 0, duplicate.stderr);
  assert.equal(duplicate.stdout, "added relation: TAC-2 blocks TAC-1\n");
  const afterDuplicate = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(afterDuplicate.code, 0, afterDuplicate.stderr);
  assert.equal(
    (JSON.parse(afterDuplicate.stdout) as ShowPayload).events.filter(
      (event) => event.kind === "relation",
    ).length,
    1,
  );

  const removed = await runCli(["issue", "unrelate", "TAC-1", "TAC-2", "--json"]);
  assert.equal(removed.code, 0, removed.stderr);
  const unrelated = JSON.parse(removed.stdout) as ShowPayload;
  assert.deepEqual(unrelated.relations, { blocks: [], blockedBy: [] });

  const afterRemove = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(afterRemove.code, 0, afterRemove.stderr);
  const removalEvents = (JSON.parse(afterRemove.stdout) as ShowPayload).events.filter(
    (event) => event.kind === "relation",
  );
  assert.equal(removalEvents.length, 2);
  assert.equal(removalEvents[1]?.actorType, "human");
  assert.deepEqual(JSON.parse(removalEvents[1]?.body ?? ""), {
    blocking: "TAC-2",
    blocked: "TAC-1",
    removed: true,
  });
});

test("issue relate and unrelate --as-agent record the token identity without a claim", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const blocked = await runCli(["issue", "add", "TAC", "Blocked work", "--json"]);
  assert.equal(blocked.code, 0, blocked.stderr);
  const blocking = await runCli(["issue", "add", "TAC", "Blocking work", "--json"]);
  assert.equal(blocking.code, 0, blocking.stderr);
  const other = await runCli(["project", "add", "OTH", "Other", "--json"]);
  assert.equal(other.code, 0, other.stderr);
  const otherIssue = await runCli(["issue", "add", "OTH", "Other work", "--json"]);
  assert.equal(otherIssue.code, 0, otherIssue.stderr);

  const registered = await runCli(["agent", "add", "alice", "--json"]);
  assert.equal(registered.code, 0, registered.stderr);
  const { token } = JSON.parse(registered.stdout) as { token: string };

  const added = await runCli(
    ["issue", "relate", "TAC-1", "TAC-2", "--as-agent", "--json"],
    { CURVED_AGENT_TOKEN: token },
  );
  assert.equal(added.code, 0, added.stderr);
  const related = JSON.parse(added.stdout) as ShowPayload;
  assert.deepEqual(related.relations, { blocks: [], blockedBy: ["TAC-2"] });
  assert.equal(related.claimedBy, null);

  const shown = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(shown.code, 0, shown.stderr);
  const relationEvents = (JSON.parse(shown.stdout) as ShowPayload).events.filter(
    (event) => event.kind === "relation",
  );
  assert.equal(relationEvents.length, 1);
  assert.equal(relationEvents[0]?.actorType, "agent");
  assert.deepEqual(JSON.parse(relationEvents[0]?.body ?? ""), {
    blocking: "TAC-2",
    blocked: "TAC-1",
    agent: "alice",
  });

  const removed = await runCli(
    ["issue", "unrelate", "TAC-1", "TAC-2", "--as-agent", "--json"],
    { CURVED_AGENT_TOKEN: token },
  );
  assert.equal(removed.code, 0, removed.stderr);
  assert.deepEqual(
    (JSON.parse(removed.stdout) as ShowPayload).relations,
    { blocks: [], blockedBy: [] },
  );

  const crossProject = await runCli(
    ["issue", "relate", "TAC-1", "OTH-1", "--as-agent", "--json"],
    { CURVED_AGENT_TOKEN: token },
  );
  assert.equal(crossProject.code, 0, crossProject.stderr);
  assert.deepEqual(
    (JSON.parse(crossProject.stdout) as ShowPayload).relations,
    { blocks: [], blockedBy: ["OTH-1"] },
  );
});

test("issue relate --as-agent without a token fails", async () => {
  const result = await runCli(
    ["issue", "relate", "TAC-1", "TAC-2", "--as-agent"],
    { CURVED_AGENT_TOKEN: "" },
  );

  assert.equal(result.code, 1, result.stderr);
  assert.match(result.stderr, /^not_authenticated: no agent token/);
  assert.equal(result.stdout, "");
});

test("issue relate validates positionals and rejects mixed actor flags", async () => {
  const missing = await runCli(["issue", "relate", "TAC-1"]);
  assert.equal(missing.code, 2, missing.stderr);
  assert.match(missing.stderr, /^issue relate requires <BLOCKED> <BLOCKING>/);

  const missingUnrelate = await runCli(["issue", "unrelate"]);
  assert.equal(missingUnrelate.code, 2, missingUnrelate.stderr);
  assert.match(
    missingUnrelate.stderr,
    /^issue unrelate requires <BLOCKED> <BLOCKING>/,
  );

  const extra = await runCli(["issue", "relate", "TAC-1", "TAC-2", "TAC-3"]);
  assert.equal(extra.code, 2, extra.stderr);
  assert.match(
    extra.stderr,
    /^issue relate accepts exactly <BLOCKED> <BLOCKING>/,
  );

  const namelessAgent = await runCli([
    "issue",
    "relate",
    "TAC-1",
    "TAC-2",
    "--actor",
    "agent",
  ]);
  assert.equal(namelessAgent.code, 1, namelessAgent.stderr);
  assert.match(namelessAgent.stderr, /^validation:/);

  const combined = await runCli([
    "issue",
    "unrelate",
    "TAC-1",
    "TAC-2",
    "--as-agent",
    "--agent",
    "alice",
  ]);
  assert.equal(combined.code, 2, combined.stderr);
  assert.match(
    combined.stderr,
    /^--as-agent cannot be combined with --actor or --agent/,
  );
});

test("issue comment --json prints the appended comment event", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const result = await runCli(["issue", "comment", "TAC-1", "Looks", "good", "--json"]);
  assert.equal(result.code, 0, result.stderr);
  const event = JSON.parse(result.stdout) as TimelineEvent;

  assert.deepEqual(
    Object.keys(event).sort(),
    [
      "actorType",
      "body",
      "createdAt",
      "fromStatus",
      "id",
      "issueId",
      "kind",
      "toStatus",
    ],
  );
  assert.equal(typeof event.id, "number");
  assert.equal(typeof event.issueId, "number");
  assert.equal(event.kind, "comment");
  assert.equal(event.actorType, "human");
  assert.equal(event.fromStatus, null);
  assert.equal(event.toStatus, null);
  assert.equal(event.body, "Looks good");
  assert.equal(new Date(event.createdAt).toISOString(), event.createdAt);
});

test("issue comment appends two actors' comments in insertion order", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const human = await runCli(["issue", "comment", "TAC-1", "Human", "first"]);
  assert.equal(human.code, 0, human.stderr);
  assert.equal(human.stdout, "commented on TAC-1 as human\n");

  const registered = await runCli(["agent", "add", "agent-1", "--json"]);
  assert.equal(registered.code, 0, registered.stderr);

  const agent = await runCli([
    "issue",
    "comment",
    "TAC-1",
    "Agent",
    "second",
    "--actor",
    "agent",
    "--agent",
    "agent-1",
  ]);
  assert.equal(agent.code, 0, agent.stderr);
  assert.equal(agent.stdout, "commented on TAC-1 as agent\n");

  const json = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const payload = JSON.parse(json.stdout) as ShowPayload;

  assert.deepEqual(
    payload.events.map((event) => event.kind),
    ["created", "comment", "comment"],
  );
  const ids = payload.events.map((event) => event.id);
  assert.deepEqual(ids, [...ids].sort((a, b) => a - b));

  assert.deepEqual(
    payload.events.slice(1).map((event) => [event.actorType, event.body]),
    [
      ["human", "Human first"],
      ["agent", "Agent second"],
    ],
  );
});

test("issue comment with an empty or blank body exits 1 with a validation error", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  for (const body of [[""], ["   "]]) {
    const result = await runCli(["issue", "comment", "TAC-1", ...body]);
    assert.equal(result.code, 1, JSON.stringify(body));
    assert.match(result.stderr, /^validation: /);
    assert.equal(result.stdout, "");
  }

  const json = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const payload = JSON.parse(json.stdout) as ShowPayload;
  assert.deepEqual(
    payload.events.map((event) => event.kind),
    ["created"],
  );
});

test("issue comment with an invalid --actor exits 1", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const result = await runCli([
    "issue",
    "comment",
    "TAC-1",
    "Hello",
    "--actor",
    "robot",
  ]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^validation: /);
  assert.equal(result.stdout, "");
});

test("issue comment --body-file appends a multi-line body", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const directory = mkdtempSync(join(tmpdir(), "curved-cli-"));
  try {
    const file = join(directory, "plan.md");
    writeFileSync(file, "## Plan\n\nline one\n\tindented\n", "utf8");

    const result = await runCli(["issue", "comment", "TAC-1", "--body-file", file]);
    assert.equal(result.code, 0, result.stderr);
    assert.equal(result.stderr, "");
    assert.equal(result.stdout, "commented on TAC-1 as human\n");

    const json = await runCli(["issue", "show", "TAC-1", "--json"]);
    assert.equal(json.code, 0, json.stderr);
    const payload = JSON.parse(json.stdout) as ShowPayload;
    assert.deepEqual(
      payload.events.map((event) => event.kind),
      ["created", "comment"],
    );
    const comment = payload.events[1];
    assert.ok(comment, "expected a comment event in the timeline");
    assert.equal(comment.actorType, "human");
    assert.equal(comment.body, "## Plan\n\nline one\n\tindented");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("issue comment rejects a body and --body-file together", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const directory = mkdtempSync(join(tmpdir(), "curved-cli-"));
  try {
    const file = join(directory, "plan.md");
    writeFileSync(file, "plan\n", "utf8");

    const result = await runCli([
      "issue",
      "comment",
      "TAC-1",
      "inline",
      "--body-file",
      file,
    ]);

    assert.equal(result.code, 2, result.stderr);
    assert.ok(
      result.stderr.startsWith(
        "issue comment accepts a body or --body-file, not both",
      ),
      result.stderr,
    );
    assert.equal(result.stdout, "");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("issue comment rejects --as-agent with --actor", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const result = await runCli([
    "issue",
    "comment",
    "TAC-1",
    "body",
    "--as-agent",
    "--actor",
    "human",
  ]);

  assert.equal(result.code, 2, result.stderr);
  assert.ok(
    result.stderr.startsWith(
      "--as-agent cannot be combined with --actor or --agent",
    ),
    result.stderr,
  );
  assert.equal(result.stdout, "");
});

test("issue comment rejects an unreadable --body-file", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const directory = mkdtempSync(join(tmpdir(), "curved-cli-"));
  try {
    const missing = join(directory, "absent.md");

    const result = await runCli([
      "issue",
      "comment",
      "TAC-1",
      "--body-file",
      missing,
    ]);

    assert.equal(result.code, 2, result.stderr);
    assert.match(result.stderr, /^cannot read --body-file .*: .*/);
    assert.equal(result.stdout, "");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("issue comment --as-agent attributes the comment to the token identity", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli([
    "issue",
    "add",
    "TAC",
    "Plan target",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(created.code, 0, created.stderr);

  const registered = await runCli(["agent", "add", "e2e-agent", "--json"]);
  assert.equal(registered.code, 0, registered.stderr);
  const { token } = JSON.parse(registered.stdout) as { token: string };

  const claimed = await runCli(["claim", "TAC"], { CURVED_AGENT_TOKEN: token });
  assert.equal(claimed.code, 0, claimed.stderr);

  const directory = mkdtempSync(join(tmpdir(), "curved-cli-"));
  try {
    const file = join(directory, "plan.md");
    writeFileSync(file, "## Implementation plan\n\nbody\n", "utf8");

    const result = await runCli(
      ["issue", "comment", "TAC-1", "--body-file", file, "--as-agent", "--json"],
      { CURVED_AGENT_TOKEN: token },
    );
    assert.equal(result.code, 0, result.stderr);
    const event = JSON.parse(result.stdout) as TimelineEvent;
    assert.equal(event.actorType, "agent");
    assert.equal(event.body, "## Implementation plan\n\nbody");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("issue comment --as-agent without a token fails", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Plan target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const directory = mkdtempSync(join(tmpdir(), "curved-cli-"));
  try {
    const file = join(directory, "plan.md");
    writeFileSync(file, "## Implementation plan\n", "utf8");

    const result = await runCli(
      ["issue", "comment", "TAC-1", "--body-file", file, "--as-agent"],
      { CURVED_AGENT_TOKEN: "" },
    );

    assert.equal(result.code, 1, result.stderr);
    assert.ok(
      result.stderr.startsWith("not_authenticated: no agent token"),
      result.stderr,
    );
    assert.equal(result.stdout, "");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("issue move updates status and reports allowed transitions", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Move target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const moved = await runCli(["issue", "move", "TAC-1", "todo"]);
  assert.equal(moved.code, 0, moved.stderr);
  assert.equal(moved.stdout, "moved TAC-1 to todo\n");

  const shown = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(shown.code, 0, shown.stderr);
  const shownPayload = JSON.parse(shown.stdout) as ShowPayload & {
    allowedTransitions: string[];
  };
  assert.equal(shownPayload.status, "todo");
  assert.deepEqual(shownPayload.allowedTransitions, ["backlog", "in_progress"]);

  // Moving an issue to its current status has no legal edge, so return to
  // backlog first and exercise the JSON form of the same move.
  const reverted = await runCli(["issue", "move", "TAC-1", "backlog"]);
  assert.equal(reverted.code, 0, reverted.stderr);
  assert.equal(reverted.stdout, "moved TAC-1 to backlog\n");

  const json = await runCli(["issue", "move", "TAC-1", "todo", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const payload = JSON.parse(json.stdout) as {
    key: string;
    status: string;
    allowedTransitions: string[];
  };
  assert.equal(payload.key, "TAC-1");
  assert.equal(payload.status, "todo");
  assert.deepEqual(payload.allowedTransitions, ["backlog", "in_progress"]);
});

test("issue move resolves padded keys in the human output", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Move target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const result = await runCli(["issue", "move", "TAC-001", "todo"]);

  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stdout, "moved TAC-1 to todo\n");
});

test("issue move along an illegal edge exits 1 with an illegal_transition error", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Move target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const result = await runCli(["issue", "move", "TAC-1", "done"]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^illegal_transition: /);
  assert.equal(result.stdout, "");

  const shown = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(shown.code, 0, shown.stderr);
  const payload = JSON.parse(shown.stdout) as ShowPayload;
  assert.equal(payload.status, "backlog");
  assert.deepEqual(
    payload.events.map((event) => event.kind),
    ["created"],
  );
});

test("issue move without a target status exits 2 with the usage block", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Move target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const result = await runCli(["issue", "move", "TAC-1"]);

  assert.equal(result.code, 2);
  assert.match(result.stderr, /Usage: curved <command> \[options\]/);
  assert.equal(result.stdout, "");
});

test("issue move --body records a status event with the transition", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Move target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const moved = await runCli([
    "issue",
    "move",
    "TAC-1",
    "todo",
    "--body",
    "starting work",
  ]);
  assert.equal(moved.code, 0, moved.stderr);
  assert.equal(moved.stdout, "moved TAC-1 to todo\n");

  const json = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const payload = JSON.parse(json.stdout) as ShowPayload;
  assert.equal(payload.status, "todo");
  assert.equal(payload.events.length, 2);

  const [createdEvent, statusEvent] = payload.events;
  assert.ok(createdEvent, "expected a created event in the timeline");
  assert.ok(statusEvent, "expected a status event in the timeline");
  assert.equal(createdEvent.kind, "created");
  assert.equal(statusEvent.kind, "status");
  assert.equal(statusEvent.actorType, "human");
  assert.equal(statusEvent.body, "starting work");
  assert.equal(statusEvent.fromStatus, "backlog");
  assert.equal(statusEvent.toStatus, "todo");
});

interface IssueJson {
  id: number;
  key: string;
  status: string;
  priority: number;
  title: string;
  claimedBy: string | null;
  allowedTransitions: string[];
  createdAt: string;
  updatedAt: string;
}

interface ReadyQueue {
  ready: IssueJson[];
  busy: string[];
}

test("agent add prints the pinned human output and a base64url token", async () => {
  const result = await runCli(["agent", "add", "alpha"]);

  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stderr, "");
  const match = /^created agent alpha\ntoken: (crv_[A-Za-z0-9_-]{32})\n$/.exec(
    result.stdout,
  );
  assert.ok(match, `unexpected stdout: ${JSON.stringify(result.stdout)}`);
});

test("agent add --json prints the created agent with its plaintext token", async () => {
  const result = await runCli(["agent", "add", "alpha", "--json"]);

  assert.equal(result.code, 0, result.stderr);
  const agent = JSON.parse(result.stdout) as {
    id: number;
    name: string;
    createdAt: string;
    token: string;
  };

  assert.deepEqual(
    Object.keys(agent).sort(),
    ["createdAt", "id", "name", "token"],
  );
  assert.equal(typeof agent.id, "number");
  assert.equal(agent.name, "alpha");
  assert.equal(new Date(agent.createdAt).toISOString(), agent.createdAt);
  assert.match(agent.token, /^crv_[A-Za-z0-9_-]{32}$/);
});

test("a duplicate agent add exits 1 with a duplicate error", async () => {
  const first = await runCli(["agent", "add", "alpha"]);
  assert.equal(first.code, 0, first.stderr);

  const result = await runCli(["agent", "add", "alpha"]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^duplicate: /);
  assert.equal(result.stdout, "");
});

test("agent queue flow claims, reviews, and completes one issue", async () => {
  const project = await runCli(["project", "add", "SEQ", "Sequence", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli([
    "issue",
    "add",
    "SEQ",
    "Queue target",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(created.code, 0, created.stderr);

  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const { token } = JSON.parse(added.stdout) as { token: string };
  const env = { CURVED_AGENT_TOKEN: token };

  const ready = await runCli(["ready", "--json"], env);
  assert.equal(ready.code, 0, ready.stderr);
  const queue = JSON.parse(ready.stdout) as ReadyQueue;
  assert.deepEqual(
    queue.ready.map((issue) => issue.key),
    ["SEQ-1"],
  );
  assert.deepEqual(queue.busy, []);

  const claimed = await runCli(["claim", "--json"], env);
  assert.equal(claimed.code, 0, claimed.stderr);
  const claimIssue = JSON.parse(claimed.stdout) as IssueJson;
  assert.equal(claimIssue.key, "SEQ-1");
  assert.equal(claimIssue.status, "in_progress");
  assert.equal(claimIssue.claimedBy, "alpha");
  assert.deepEqual(claimIssue.allowedTransitions, ["todo", "in_review"]);

  const claimTimeline = await runCli(["issue", "show", "SEQ-1", "--json"]);
  assert.equal(claimTimeline.code, 0, claimTimeline.stderr);
  const claimEvents = (JSON.parse(claimTimeline.stdout) as ShowPayload).events;
  assert.deepEqual(
    claimEvents.map((event) => event.kind),
    ["created", "claim"],
  );
  const claimEvent = claimEvents[1];
  assert.ok(claimEvent, "expected a claim event in the timeline");
  assert.equal(claimEvent.actorType, "agent");
  assert.equal(claimEvent.fromStatus, "todo");
  assert.equal(claimEvent.toStatus, "in_progress");

  const busyClaim = await runCli(["claim", "--json"], env);
  assert.equal(busyClaim.code, 1);
  assert.match(busyClaim.stderr, /^no_ready_issue: /);
  assert.equal(busyClaim.stdout, "");

  const busyReady = await runCli(["ready", "--json"], env);
  assert.equal(busyReady.code, 0, busyReady.stderr);
  const busyQueue = JSON.parse(busyReady.stdout) as ReadyQueue;
  assert.deepEqual(busyQueue.ready, []);
  assert.deepEqual(busyQueue.busy, ["SEQ-1"]);

  const busyText = await runCli(["ready"], env);
  assert.equal(busyText.code, 0, busyText.stderr);
  assert.equal(busyText.stdout, "busy: SEQ-1\n");

  const reviewed = await runCli(
    ["review", "SEQ-1", "ready", "for", "review", "--json"],
    env,
  );
  assert.equal(reviewed.code, 0, reviewed.stderr);
  const reviewedIssue = JSON.parse(reviewed.stdout) as IssueJson;
  assert.equal(reviewedIssue.key, "SEQ-1");
  assert.equal(reviewedIssue.status, "in_review");
  assert.equal(reviewedIssue.claimedBy, "alpha");

  const reviewTimeline = await runCli(["issue", "show", "SEQ-1", "--json"]);
  assert.equal(reviewTimeline.code, 0, reviewTimeline.stderr);
  const reviewEvents = (JSON.parse(reviewTimeline.stdout) as ShowPayload).events;
  assert.deepEqual(
    reviewEvents.map((event) => event.kind),
    ["created", "claim", "review_submitted"],
  );
  const reviewEvent = reviewEvents[2];
  assert.ok(reviewEvent, "expected a review_submitted event in the timeline");
  assert.equal(reviewEvent.actorType, "agent");
  assert.equal(reviewEvent.body, "ready for review");
  assert.equal(reviewEvent.fromStatus, "in_progress");
  assert.equal(reviewEvent.toStatus, "in_review");

  const busyAgain = await runCli(["claim", "--json"], env);
  assert.equal(busyAgain.code, 1);
  assert.match(busyAgain.stderr, /^no_ready_issue: /);
  assert.equal(busyAgain.stdout, "");

  const done = await runCli(["issue", "move", "SEQ-1", "done"]);
  assert.equal(done.code, 0, done.stderr);
  assert.equal(done.stdout, "moved SEQ-1 to done\n");

  const emptyClaim = await runCli(["claim", "--json"], env);
  assert.equal(emptyClaim.code, 1);
  assert.match(emptyClaim.stderr, /^no_ready_issue: /);
  assert.equal(emptyClaim.stdout, "");
});

test("claim and ready track one busy claim per project", async () => {
  for (const key of ["ALP", "BET"]) {
    const project = await runCli(["project", "add", key, key, "--json"]);
    assert.equal(project.code, 0, project.stderr);
    const created = await runCli([
      "issue",
      "add",
      key,
      `${key} task`,
      "--status",
      "todo",
      "--json",
    ]);
    assert.equal(created.code, 0, created.stderr);
  }

  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const { token } = JSON.parse(added.stdout) as { token: string };
  const env = { CURVED_AGENT_TOKEN: token };

  const firstClaim = await runCli(["claim", "ALP", "--json"], env);
  assert.equal(firstClaim.code, 0, firstClaim.stderr);
  assert.equal((JSON.parse(firstClaim.stdout) as IssueJson).key, "ALP-1");

  const firstReady = await runCli(["ready", "--json"], env);
  assert.equal(firstReady.code, 0, firstReady.stderr);
  assert.deepEqual((JSON.parse(firstReady.stdout) as ReadyQueue).busy, [
    "ALP-1",
  ]);

  const firstText = await runCli(["ready"], env);
  assert.equal(firstText.code, 0, firstText.stderr);
  assert.equal(firstText.stdout, "BET-1\t3\ttodo\tBET task\nbusy: ALP-1\n");

  const secondClaim = await runCli(["claim", "BET", "--json"], env);
  assert.equal(secondClaim.code, 0, secondClaim.stderr);
  assert.equal((JSON.parse(secondClaim.stdout) as IssueJson).key, "BET-1");

  const busySameProject = await runCli(["claim", "ALP", "--json"], env);
  assert.equal(busySameProject.code, 1);
  assert.match(busySameProject.stderr, /^agent_busy: .*ALP-1/);
  assert.equal(busySameProject.stdout, "");

  const bothReady = await runCli(["ready", "--json"], env);
  assert.equal(bothReady.code, 0, bothReady.stderr);
  assert.deepEqual((JSON.parse(bothReady.stdout) as ReadyQueue).busy, [
    "ALP-1",
    "BET-1",
  ]);

  const bothText = await runCli(["ready"], env);
  assert.equal(bothText.code, 0, bothText.stderr);
  assert.equal(bothText.stdout, "busy: ALP-1, BET-1\n");

  const filtered = await runCli(["ready", "BET", "--json"], env);
  assert.equal(filtered.code, 0, filtered.stderr);
  assert.deepEqual((JSON.parse(filtered.stdout) as ReadyQueue).busy, [
    "BET-1",
  ]);
});

test("queue commands reject missing and invalid agent tokens", async () => {
  const project = await runCli(["project", "add", "AUT", "Auth", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli([
    "issue",
    "add",
    "AUT",
    "Auth target",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(created.code, 0, created.stderr);
  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const { token } = JSON.parse(added.stdout) as { token: string };

  const missing = await runCli(["claim"], { CURVED_AGENT_TOKEN: "" });
  assert.equal(missing.code, 1);
  assert.match(missing.stderr, /^not_authenticated: /);
  assert.equal(missing.stdout, "");

  const unchanged = await runCli(["issue", "show", "AUT-1", "--json"]);
  assert.equal(unchanged.code, 0, unchanged.stderr);
  const unchangedIssue = JSON.parse(unchanged.stdout) as IssueJson;
  assert.equal(unchangedIssue.status, "todo");
  assert.equal(unchangedIssue.claimedBy, null);

  const invalid = await runCli(["claim"], { CURVED_AGENT_TOKEN: "crv_invalid" });
  assert.equal(invalid.code, 1);
  assert.match(invalid.stderr, /^not_authenticated: /);
  assert.equal(invalid.stdout, "");

  const readyWithoutToken = await runCli(["ready"]);
  assert.equal(readyWithoutToken.code, 1);
  assert.match(readyWithoutToken.stderr, /^not_authenticated: /);
  assert.equal(readyWithoutToken.stdout, "");

  const humanReady = await runCli(["ready", "--human", "--json"]);
  assert.equal(humanReady.code, 0, humanReady.stderr);
  const queue = JSON.parse(humanReady.stdout) as ReadyQueue;
  assert.deepEqual(queue.busy, []);
  assert.deepEqual(
    queue.ready.map((issue) => issue.key),
    ["AUT-1"],
  );

  const authenticated = await runCli(["claim", "--json"], {
    CURVED_AGENT_TOKEN: token,
  });
  assert.equal(authenticated.code, 0, authenticated.stderr);
});

test("ready --human, claim, and release print the pinned human formats", async () => {
  const project = await runCli(["project", "add", "HUM", "Human", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli([
    "issue",
    "add",
    "HUM",
    "Alpha task",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(created.code, 0, created.stderr);

  const ready = await runCli(["ready", "--human"]);
  assert.equal(ready.code, 0, ready.stderr);
  assert.equal(ready.stdout, "HUM-1\t3\ttodo\tAlpha task\nbusy: -\n");

  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const { token } = JSON.parse(added.stdout) as { token: string };
  const env = { CURVED_AGENT_TOKEN: token };

  const second = await runCli([
    "issue",
    "add",
    "HUM",
    "Beta task",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(second.code, 0, second.stderr);

  const claimed = await runCli(["claim"], env);
  assert.equal(claimed.code, 0, claimed.stderr);
  assert.equal(claimed.stdout, "claimed HUM-1\n");

  const released = await runCli(["release", "HUM-1", "--json"], env);
  assert.equal(released.code, 0, released.stderr);
  const releasedIssue = JSON.parse(released.stdout) as IssueJson;
  assert.equal(releasedIssue.key, "HUM-1");
  assert.equal(releasedIssue.status, "todo");
  assert.equal(releasedIssue.claimedBy, null);

  const timeline = await runCli(["issue", "show", "HUM-1", "--json"]);
  assert.equal(timeline.code, 0, timeline.stderr);
  const events = (JSON.parse(timeline.stdout) as ShowPayload).events;
  assert.deepEqual(
    events.map((event) => event.kind),
    ["created", "claim", "release"],
  );
  const releaseEvent = events[2];
  assert.ok(releaseEvent, "expected a release event in the timeline");
  assert.equal(releaseEvent.actorType, "agent");
  assert.equal(releaseEvent.fromStatus, "in_progress");
  assert.equal(releaseEvent.toStatus, "todo");

  const reclaimed = await runCli(["claim"], env);
  assert.equal(reclaimed.code, 0, reclaimed.stderr);
  assert.equal(reclaimed.stdout, "claimed HUM-1\n");

  const humanRelease = await runCli(["release", "HUM-1"], env);
  assert.equal(humanRelease.code, 0, humanRelease.stderr);
  assert.equal(humanRelease.stdout, "released HUM-1\n");
});

test("review without a summary word is a usage error", async () => {
  const project = await runCli(["project", "add", "REV", "Review", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli([
    "issue",
    "add",
    "REV",
    "Review target",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(created.code, 0, created.stderr);
  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const { token } = JSON.parse(added.stdout) as { token: string };
  const env = { CURVED_AGENT_TOKEN: token };
  const claimed = await runCli(["claim", "--json"], env);
  assert.equal(claimed.code, 0, claimed.stderr);

  const result = await runCli(["review", "REV-1"], env);

  assert.equal(result.code, 2);
  assert.match(result.stderr, /Usage: curved <command> \[options\]/);
  assert.equal(result.stdout, "");
});

test("issue comment requires a registered agent for the agent actor", async () => {
  const project = await runCli(["project", "add", "CMT", "Comment", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "CMT", "Comment target", "--json"]);
  assert.equal(created.code, 0, created.stderr);
  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);

  const commented = await runCli([
    "issue",
    "comment",
    "CMT-1",
    "note",
    "--actor",
    "agent",
    "--agent",
    "alpha",
  ]);
  assert.equal(commented.code, 0, commented.stderr);
  assert.equal(commented.stdout, "commented on CMT-1 as agent\n");

  const unknown = await runCli([
    "issue",
    "comment",
    "CMT-1",
    "note",
    "--actor",
    "agent",
    "--agent",
    "beta",
  ]);
  assert.equal(unknown.code, 1);
  assert.match(unknown.stderr, /^not_found: /);
  assert.equal(unknown.stdout, "");
});

test("blocking an issue records a reason and unblocking restores readiness", async () => {
  const project = await runCli(["project", "add", "BLK", "Blocking", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli([
    "issue",
    "add",
    "BLK",
    "Blocking target",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(created.code, 0, created.stderr);
  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const { token } = JSON.parse(added.stdout) as { token: string };
  const env = { CURVED_AGENT_TOKEN: token };

  const claimed = await runCli(["claim", "BLK"], env);
  assert.equal(claimed.code, 0, claimed.stderr);
  assert.equal(claimed.stdout, "claimed BLK-1\n");

  const blocked = await runCli(
    ["issue", "block", "BLK-1", "waiting", "on", "design", "--json"],
    env,
  );
  assert.equal(blocked.code, 0, blocked.stderr);
  const blockedIssue = JSON.parse(blocked.stdout) as {
    key: string;
    status: string;
    blockedReason: string | null;
    claimedBy: string | null;
  };
  assert.equal(blockedIssue.key, "BLK-1");
  assert.equal(blockedIssue.status, "todo");
  assert.equal(blockedIssue.blockedReason, "waiting on design");
  assert.equal(blockedIssue.claimedBy, null);

  const timeline = await runCli(["issue", "show", "BLK-1", "--json"]);
  assert.equal(timeline.code, 0, timeline.stderr);
  const events = (JSON.parse(timeline.stdout) as ShowPayload).events;
  const blockEvent = events.at(-1);
  assert.ok(blockEvent, "expected a blocked event in the timeline");
  assert.equal(blockEvent.kind, "blocked");
  assert.equal(blockEvent.actorType, "agent");
  assert.equal(blockEvent.body, "waiting on design");
  assert.equal(blockEvent.fromStatus, "in_progress");
  assert.equal(blockEvent.toStatus, "todo");

  const listed = await runCli(["issue", "list", "BLK"]);
  assert.equal(listed.code, 0, listed.stderr);
  assert.equal(
    listed.stdout,
    "BLK-1\ttodo\t3\tBlocking target\twaiting on design\t-\n",
  );

  const shown = await runCli(["issue", "show", "BLK-1"]);
  assert.equal(shown.code, 0, shown.stderr);
  assert.ok(
    shown.stdout.includes("blocked_reason: waiting on design"),
    `unexpected stdout: ${JSON.stringify(shown.stdout)}`,
  );

  const readyWhileBlocked = await runCli(["ready", "BLK"], env);
  assert.equal(readyWhileBlocked.code, 0, readyWhileBlocked.stderr);
  assert.equal(readyWhileBlocked.stdout, "busy: -\n");

  const claimWhileBlocked = await runCli(["claim", "BLK"], env);
  assert.equal(claimWhileBlocked.code, 1);
  assert.match(claimWhileBlocked.stderr, /^no_ready_issue: /);
  assert.equal(claimWhileBlocked.stdout, "");

  const unblocked = await runCli(["issue", "unblock", "BLK-1", "--json"]);
  assert.equal(unblocked.code, 0, unblocked.stderr);
  const unblockedIssue = JSON.parse(unblocked.stdout) as {
    status: string;
    blockedReason: string | null;
  };
  assert.equal(unblockedIssue.status, "todo");
  assert.equal(unblockedIssue.blockedReason, null);

  const readyAgain = await runCli(["ready", "BLK"], env);
  assert.equal(readyAgain.code, 0, readyAgain.stderr);
  assert.equal(readyAgain.stdout, "BLK-1\t3\ttodo\tBlocking target\nbusy: -\n");
});

test("block and unblock reject missing credentials, wrong actors, wrong status, and blank reasons", async () => {
  const added = await runCli(["agent", "add", "alpha", "--json"]);
  assert.equal(added.code, 0, added.stderr);
  const { token } = JSON.parse(added.stdout) as { token: string };
  const env = { CURVED_AGENT_TOKEN: token };

  const authProject = await runCli(["project", "add", "ATH", "Auth", "--json"]);
  assert.equal(authProject.code, 0, authProject.stderr);
  const authIssue = await runCli(["issue", "add", "ATH", "Auth target", "--json"]);
  assert.equal(authIssue.code, 0, authIssue.stderr);

  const withoutToken = await runCli(["issue", "block", "ATH-1", "because"], {
    CURVED_AGENT_TOKEN: "",
  });
  assert.equal(withoutToken.code, 1);
  assert.match(withoutToken.stderr, /^not_authenticated: /);
  assert.equal(withoutToken.stdout, "");

  const unblockProject = await runCli(["project", "add", "UNB", "Unblock", "--json"]);
  assert.equal(unblockProject.code, 0, unblockProject.stderr);
  const unblockIssue = await runCli([
    "issue",
    "add",
    "UNB",
    "Unblock target",
    "--json",
  ]);
  assert.equal(unblockIssue.code, 0, unblockIssue.stderr);

  const forbiddenUnblock = await runCli([
    "issue",
    "unblock",
    "UNB-1",
    "--actor",
    "agent",
    "--agent",
    "alpha",
  ]);
  assert.equal(forbiddenUnblock.code, 1);
  assert.match(forbiddenUnblock.stderr, /^forbidden_transition: /);
  assert.equal(forbiddenUnblock.stdout, "");

  const statusProject = await runCli(["project", "add", "WST", "Wrong", "--json"]);
  assert.equal(statusProject.code, 0, statusProject.stderr);
  const statusIssue = await runCli([
    "issue",
    "add",
    "WST",
    "Wrong status target",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(statusIssue.code, 0, statusIssue.stderr);
  const statusClaim = await runCli(["claim", "WST"], env);
  assert.equal(statusClaim.code, 0, statusClaim.stderr);
  const statusReview = await runCli(["review", "WST-1", "ready", "--json"], env);
  assert.equal(statusReview.code, 0, statusReview.stderr);

  const illegalBlock = await runCli(
    ["issue", "block", "WST-1", "not in progress"],
    env,
  );
  assert.equal(illegalBlock.code, 1);
  assert.match(illegalBlock.stderr, /^illegal_transition: /);
  assert.equal(illegalBlock.stdout, "");

  const blankProject = await runCli(["project", "add", "VAL", "Blank", "--json"]);
  assert.equal(blankProject.code, 0, blankProject.stderr);
  const blankIssue = await runCli(["issue", "add", "VAL", "Blank target", "--json"]);
  assert.equal(blankIssue.code, 0, blankIssue.stderr);

  const blankReason = await runCli(["issue", "block", "VAL-1", "   "], env);
  assert.equal(blankReason.code, 1);
  assert.match(blankReason.stderr, /^validation: /);
  assert.equal(blankReason.stdout, "");
});

test("git-branch prints the canonical branch name", async () => {
  await createProject(testDb.ports, { key: "TAC", name: "Tac" });
  await createIssue(testDb.ports, { project: "TAC", title: "Fix login" });

  const result = await runCli(["git-branch", "TAC-1"]);

  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stdout, "TAC-1-fix-login\n");
});

test("git-branch resolves padded keys to the canonical key", async () => {
  await createProject(testDb.ports, { key: "TAC", name: "Tac" });
  await createIssue(testDb.ports, { project: "TAC", title: "Fix login" });

  const result = await runCli(["git-branch", "TAC-001"]);

  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stdout, "TAC-1-fix-login\n");
});

test("git-branch --json prints the key and branch", async () => {
  await createProject(testDb.ports, { key: "TAC", name: "Tac" });
  await createIssue(testDb.ports, { project: "TAC", title: "Fix login" });

  const result = await runCli(["git-branch", "TAC-1", "--json"]);

  assert.equal(result.code, 0, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), {
    key: "TAC-1",
    branch: "TAC-1-fix-login",
  });
});

test("git-branch exits 1 for an unknown key", async () => {
  await createProject(testDb.ports, { key: "TAC", name: "Tac" });

  const result = await runCli(["git-branch", "TAC-9"]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^not_found: /);
  assert.equal(result.stdout, "");
});

test("feature add prints the pinned line and joins the title words", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const result = await runCli([
    "feature",
    "add",
    "TAC",
    "Offline",
    "mode",
    "--description",
    "Ship without the network",
  ]);

  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stdout, "created feature F1 (Offline mode)\n");
});

test("feature add --json prints the created feature", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const result = await runCli([
    "feature",
    "add",
    "TAC",
    "Offline",
    "mode",
    "--description",
    "Ship without the network",
    "--json",
  ]);

  assert.equal(result.code, 0, result.stderr);
  const feature = JSON.parse(result.stdout) as FeatureJson;
  assert.equal(feature.projectKey, "TAC");
  assert.equal(feature.number, 1);
  assert.equal(feature.title, "Offline mode");
  assert.equal(feature.description, "Ship without the network");
  assert.equal(feature.status, "planned");
  assert.deepEqual(feature.allowedTransitions, ["in_progress"]);
});

test("feature add with a blank title exits 1 with a validation error", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const result = await runCli(["feature", "add", "TAC", "   "]);

  assert.equal(result.code, 1);
  assert.match(result.stderr, /^validation: feature title must not be empty/);
  assert.equal(result.stdout, "");
});

test("feature add --as-agent requires a token and records the agent", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const missing = await runCli(
    ["feature", "add", "TAC", "Agent", "plan", "--as-agent"],
    { CURVED_AGENT_TOKEN: "" },
  );
  assert.equal(missing.code, 1);
  assert.ok(
    missing.stderr.startsWith("not_authenticated: no agent token"),
    missing.stderr,
  );
  assert.equal(missing.stdout, "");

  const registered = await runCli(["agent", "add", "plan-agent", "--json"]);
  assert.equal(registered.code, 0, registered.stderr);
  const { token } = JSON.parse(registered.stdout) as { token: string };

  const created = await runCli(
    ["feature", "add", "TAC", "Agent", "plan", "--as-agent"],
    { CURVED_AGENT_TOKEN: token },
  );
  assert.equal(created.code, 0, created.stderr);
  assert.equal(created.stdout, "created feature F1 (Agent plan)\n");
});

test("feature list prints number-ordered rows, filters by status, and prints JSON", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  for (const title of ["First slice", "Second slice", "Third slice"]) {
    const added = await runCli(["feature", "add", "TAC", title]);
    assert.equal(added.code, 0, added.stderr);
  }

  const second = await runCli(["feature", "move", "TAC", "2", "in_progress"]);
  assert.equal(second.code, 0, second.stderr);
  const third = await runCli(["feature", "move", "TAC", "3", "in_progress"]);
  assert.equal(third.code, 0, third.stderr);
  const thirdDone = await runCli(["feature", "move", "TAC", "3", "done"]);
  assert.equal(thirdDone.code, 0, thirdDone.stderr);

  const all = await runCli(["feature", "list", "TAC"]);
  assert.equal(all.code, 0, all.stderr);
  assert.equal(
    all.stdout,
    "F1\tplanned\tFirst slice\nF2\tin_progress\tSecond slice\nF3\tdone\tThird slice\n",
  );

  const planned = await runCli(["feature", "list", "TAC", "--status", "planned"]);
  assert.equal(planned.code, 0, planned.stderr);
  assert.equal(planned.stdout, "F1\tplanned\tFirst slice\n");

  const json = await runCli(["feature", "list", "TAC", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const features = JSON.parse(json.stdout) as FeatureJson[];
  assert.deepEqual(
    features.map((feature) => feature.number),
    [1, 2, 3],
  );

  const unknown = await runCli(["feature", "list", "NOPE"]);
  assert.equal(unknown.code, 1);
  assert.match(unknown.stderr, /^not_found: /);
  assert.equal(unknown.stdout, "");
});

test("feature move follows legal edges and rejects an illegal one", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const added = await runCli(["feature", "add", "TAC", "Move target"]);
  assert.equal(added.code, 0, added.stderr);

  const started = await runCli(["feature", "move", "TAC", "1", "in_progress"]);
  assert.equal(started.code, 0, started.stderr);
  assert.equal(started.stdout, "moved F1 to in_progress\n");

  const done = await runCli(["feature", "move", "TAC", "1", "done"]);
  assert.equal(done.code, 0, done.stderr);
  assert.equal(done.stdout, "moved F1 to done\n");

  const back = await runCli(["feature", "move", "TAC", "1", "in_progress"]);
  assert.equal(back.code, 0, back.stderr);
  assert.equal(back.stdout, "moved F1 to in_progress\n");

  const planned = await runCli(["feature", "move", "TAC", "1", "planned"]);
  assert.equal(planned.code, 0, planned.stderr);
  assert.equal(planned.stdout, "moved F1 to planned\n");

  const second = await runCli(["feature", "add", "TAC", "Second target"]);
  assert.equal(second.code, 0, second.stderr);
  const illegalEdge = await runCli(["feature", "move", "TAC", "2", "done"]);
  assert.equal(illegalEdge.code, 1);
  assert.match(
    illegalEdge.stderr,
    /^illegal_transition: feature F2 cannot move from "planned" to "done"/,
  );
  assert.equal(illegalEdge.stdout, "");
});

test("feature move --json prints the moved feature", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const added = await runCli(["feature", "add", "TAC", "Move target"]);
  assert.equal(added.code, 0, added.stderr);

  const result = await runCli([
    "feature",
    "move",
    "TAC",
    "1",
    "in_progress",
    "--json",
  ]);

  assert.equal(result.code, 0, result.stderr);
  const feature = JSON.parse(result.stdout) as FeatureJson;
  assert.equal(feature.number, 1);
  assert.equal(feature.status, "in_progress");
  assert.deepEqual(feature.allowedTransitions, ["planned", "done"]);
});

test("feature move rejects bad numbers, missing arguments, and --as-agent", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const added = await runCli(["feature", "add", "TAC", "Move target"]);
  assert.equal(added.code, 0, added.stderr);

  for (const number of ["0", "-1", "1.5"]) {
    const result = await runCli(["feature", "move", "TAC", number, "in_progress"]);
    assert.equal(result.code, 2, `${number}: ${result.stderr}`);
    assert.match(result.stderr, /feature number must be a positive integer/);
    assert.equal(result.stdout, "");
  }

  const missing = await runCli(["feature", "move", "TAC"]);
  assert.equal(missing.code, 2);
  assert.match(missing.stderr, /feature move requires <PROJECT> <number> <status>/);
  assert.equal(missing.stdout, "");

  const asAgent = await runCli([
    "feature",
    "move",
    "TAC",
    "1",
    "in_progress",
    "--as-agent",
  ]);
  assert.equal(asAgent.code, 2);
  assert.match(asAgent.stderr, /unknown option "--as-agent"/);
  assert.equal(asAgent.stdout, "");
});

test("feature help renders the group and every subcommand", async () => {
  const group = await runCli(["feature", "--help"]);
  assert.equal(group.code, 0, group.stderr);
  assert.match(group.stdout, /^Usage: curved feature <subcommand>/);
  for (const child of ["feature add", "feature list", "feature move"]) {
    assert.ok(group.stdout.includes(child), group.stdout);
  }
  assert.equal(group.stderr, "");

  const add = await runCli(["feature", "add", "--help"]);
  assert.equal(add.code, 0, add.stderr);
  assert.match(
    add.stdout,
    /^Usage: curved feature add <PROJECT> <title\.\.\.> \[--description <text>\] \[--as-agent\]/,
  );
  for (const flag of ["--description <text>", "--as-agent"]) {
    assert.ok(add.stdout.includes(flag), `missing ${flag} in:\n${add.stdout}`);
  }

  const list = await runCli(["feature", "list", "--help"]);
  assert.equal(list.code, 0, list.stderr);
  assert.match(
    list.stdout,
    /^Usage: curved feature list <PROJECT> \[--status <planned\|in_progress\|done>\]/,
  );
  assert.ok(list.stdout.includes("--status <planned|in_progress|done>"), list.stdout);

  const move = await runCli(["feature", "move", "--help"]);
  assert.equal(move.code, 0, move.stderr);
  assert.match(move.stdout, /^Usage: curved feature move <PROJECT> <number> <status>/);
  assert.match(move.stdout, /<number>\s+required/);

  const viaHelp = await runCli(["help", "feature", "move"]);
  assert.equal(viaHelp.code, 0, viaHelp.stderr);
  assert.equal(viaHelp.stdout, move.stdout);
});

test("issue help lists edit and label and documents the new flags", async () => {
  const group = await runCli(["issue", "--help"]);
  assert.equal(group.code, 0, group.stderr);
  assert.ok(group.stdout.includes("issue edit <KEY>"), group.stdout);
  assert.ok(group.stdout.includes("issue label <KEY>"), group.stdout);

  const edit = await runCli(["issue", "edit", "--help"]);
  assert.equal(edit.code, 0, edit.stderr);
  assert.match(edit.stdout, /^Usage: curved issue edit <KEY>/);
  for (const flag of [
    "--title <text>",
    "--description <text>",
    "--priority <1-4>",
    "--actor",
    "--agent <name>",
  ]) {
    assert.ok(edit.stdout.includes(flag), `missing ${flag} in:\n${edit.stdout}`);
  }

  const label = await runCli(["issue", "label", "--help"]);
  assert.equal(label.code, 0, label.stderr);
  assert.match(label.stdout, /^Usage: curved issue label <KEY>/);
  for (const flag of ["--actor", "--agent <name>"]) {
    assert.ok(label.stdout.includes(flag), `missing ${flag} in:\n${label.stdout}`);
  }

  const list = await runCli(["issue", "list", "--help"]);
  assert.equal(list.code, 0, list.stderr);
  for (const flag of ["--status", "--as-agent"]) {
    assert.ok(list.stdout.includes(flag), `missing ${flag} in:\n${list.stdout}`);
  }

  const show = await runCli(["issue", "show", "--help"]);
  assert.equal(show.code, 0, show.stderr);
  assert.ok(show.stdout.includes("--as-agent"), show.stdout);

  const add = await runCli(["issue", "add", "--help"]);
  assert.equal(add.code, 0, add.stderr);
  assert.ok(add.stdout.includes("--as-agent"), add.stdout);
});

test("issue edit updates fields with --json and appends no event", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Original title", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const edited = await runCli([
    "issue",
    "edit",
    "TAC-1",
    "--title",
    "Edited title",
    "--description",
    "Edited description",
    "--priority",
    "1",
    "--json",
  ]);
  assert.equal(edited.code, 0, edited.stderr);
  const updated = JSON.parse(edited.stdout) as {
    key: string;
    title: string;
    description: string;
    priority: number;
    status: string;
  };
  assert.equal(updated.key, "TAC-1");
  assert.equal(updated.title, "Edited title");
  assert.equal(updated.description, "Edited description");
  assert.equal(updated.priority, 1);
  assert.equal(updated.status, "backlog");

  const padded = await runCli([
    "issue",
    "edit",
    "TAC-001",
    "--title",
    "Padded title",
  ]);
  assert.equal(padded.code, 0, padded.stderr);
  assert.equal(padded.stdout, "updated issue TAC-1\n");

  const human = await runCli(["issue", "edit", "TAC-1", "--priority", "2"]);
  assert.equal(human.code, 0, human.stderr);
  assert.equal(human.stdout, "updated issue TAC-1\n");

  const shown = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(shown.code, 0, shown.stderr);
  const payload = JSON.parse(shown.stdout) as ShowPayload;
  assert.equal(payload.title, "Padded title");
  assert.equal(payload.priority, 2);
  assert.deepEqual(
    payload.events.map((event) => event.kind),
    ["created"],
  );
});

test("issue edit rejects empty edits, non-human actors, and unknown options", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Edit target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const noFields = await runCli(["issue", "edit", "TAC-1"]);
  assert.equal(noFields.code, 1);
  assert.match(noFields.stderr, /^validation: /);
  assert.match(
    noFields.stderr,
    /at least one of title, description, priority, or spec is required/,
  );
  assert.equal(noFields.stdout, "");

  const forbidden = await runCli([
    "issue",
    "edit",
    "TAC-1",
    "--title",
    "Nope",
    "--actor",
    "agent",
    "--agent",
    "bot",
  ]);
  assert.equal(forbidden.code, 1);
  assert.match(forbidden.stderr, /^forbidden_transition: /);
  assert.equal(forbidden.stdout, "");

  const unknown = await runCli(["issue", "edit", "TAC-1", "--project", "TAC"]);
  assert.equal(unknown.code, 2);
  assert.match(unknown.stderr, /unknown option "--project"/);
  assert.equal(unknown.stdout, "");

  const missingKey = await runCli(["issue", "edit", "--title", "Nope"]);
  assert.equal(missingKey.code, 2);
  assert.match(missingKey.stderr, /issue edit requires <KEY>/);
  assert.equal(missingKey.stdout, "");
});

test("issue label replaces labels, sorts and dedupes, and clears the set", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const created = await runCli(["issue", "add", "TAC", "Label target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const first = await runCli(["issue", "label", "TAC-1", "bug", "ui"]);
  assert.equal(first.code, 0, first.stderr);
  assert.equal(first.stdout, "set labels on TAC-1: bug, ui\n");

  const afterFirst = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(afterFirst.code, 0, afterFirst.stderr);
  const firstPayload = JSON.parse(afterFirst.stdout) as ShowPayload;
  assert.deepEqual(firstPayload.labels, ["bug", "ui"]);

  const replaced = await runCli([
    "issue",
    "label",
    "TAC-1",
    " ui ",
    "bug",
    "bug",
    "zeta",
  ]);
  assert.equal(replaced.code, 0, replaced.stderr);
  assert.equal(replaced.stdout, "set labels on TAC-1: bug, ui, zeta\n");

  const afterReplace = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(afterReplace.code, 0, afterReplace.stderr);
  const replacedPayload = JSON.parse(afterReplace.stdout) as ShowPayload;
  assert.deepEqual(replacedPayload.labels, ["bug", "ui", "zeta"]);

  const cleared = await runCli(["issue", "label", "TAC-1"]);
  assert.equal(cleared.code, 0, cleared.stderr);
  assert.equal(cleared.stdout, "set labels on TAC-1: -\n");

  const afterClear = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(afterClear.code, 0, afterClear.stderr);
  const payload = JSON.parse(afterClear.stdout) as ShowPayload;
  assert.deepEqual(payload.labels, []);
  assert.equal(
    payload.events.filter((event) => event.kind === "labels").length,
    3,
  );
});

test("issue label validates its key and actor", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const unknown = await runCli(["issue", "label", "TAC-99", "bug"]);
  assert.equal(unknown.code, 1);
  assert.match(unknown.stderr, /^not_found: /);
  assert.equal(unknown.stdout, "");

  const created = await runCli(["issue", "add", "TAC", "Label target", "--json"]);
  assert.equal(created.code, 0, created.stderr);

  const forbidden = await runCli([
    "issue",
    "label",
    "TAC-1",
    "bug",
    "--actor",
    "agent",
    "--agent",
    "bot",
  ]);
  assert.equal(forbidden.code, 1);
  assert.match(forbidden.stderr, /^forbidden_transition: /);
  assert.equal(forbidden.stdout, "");

  const missing = await runCli(["issue", "label"]);
  assert.equal(missing.code, 2);
  assert.match(missing.stderr, /issue label requires <KEY>/);
  assert.equal(missing.stdout, "");
});

test("issue list --status filters JSON and the six-column human row", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);
  const backlog = await runCli(["issue", "add", "TAC", "Backlog task", "--json"]);
  assert.equal(backlog.code, 0, backlog.stderr);
  const todo = await runCli([
    "issue",
    "add",
    "TAC",
    "Todo task",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(todo.code, 0, todo.stderr);
  const review = await runCli([
    "issue",
    "add",
    "TAC",
    "Review task",
    "--status",
    "in_review",
    "--json",
  ]);
  assert.equal(review.code, 0, review.stderr);

  const filtered = await runCli([
    "issue",
    "list",
    "TAC",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(filtered.code, 0, filtered.stderr);
  const issues = JSON.parse(filtered.stdout) as IssueJson[];
  assert.deepEqual(
    issues.map((issue) => issue.key),
    ["TAC-2"],
  );

  const human = await runCli(["issue", "list", "TAC", "--status", "todo"]);
  assert.equal(human.code, 0, human.stderr);
  assert.equal(human.stdout, "TAC-2\ttodo\t3\tTodo task\t-\t-\n");

  const invalid = await runCli(["issue", "list", "TAC", "--status", "bogus"]);
  assert.equal(invalid.code, 1);
  assert.match(invalid.stderr, /^validation: issue status /);
  assert.equal(invalid.stdout, "");

  const unknownProject = await runCli([
    "issue",
    "list",
    "NOPE",
    "--status",
    "todo",
  ]);
  assert.equal(unknownProject.code, 1);
  assert.match(unknownProject.stderr, /^not_found: /);
  assert.equal(unknownProject.stdout, "");
});

test("issue add, list, and show --as-agent use the token identity", async () => {
  const project = await runCli(["project", "add", "TAC", "Tac", "--json"]);
  assert.equal(project.code, 0, project.stderr);

  const registered = await runCli(["agent", "add", "bot", "--json"]);
  assert.equal(registered.code, 0, registered.stderr);
  const { token } = JSON.parse(registered.stdout) as { token: string };
  const env = { CURVED_AGENT_TOKEN: token };

  const agentIssue = await runCli(
    ["issue", "add", "TAC", "Agent task", "--as-agent"],
    env,
  );
  assert.equal(agentIssue.code, 0, agentIssue.stderr);
  assert.equal(agentIssue.stdout, "created issue TAC-1 (Agent task)\n");

  const shownAgent = await runCli(["issue", "show", "TAC-1", "--json"]);
  assert.equal(shownAgent.code, 0, shownAgent.stderr);
  const shownAgentPayload = JSON.parse(shownAgent.stdout) as ShowPayload;
  const [createdEvent] = shownAgentPayload.events;
  assert.ok(createdEvent, "expected a created event in the timeline");
  assert.equal(createdEvent.kind, "created");
  assert.equal(createdEvent.actorType, "agent");

  const spec = await runCli(
    ["issue", "add", "TAC", "Agent spec", "--spec", "--as-agent"],
    env,
  );
  assert.equal(spec.code, 1);
  assert.match(spec.stderr, /^forbidden_transition: /);
  assert.equal(spec.stdout, "");

  const todo = await runCli([
    "issue",
    "add",
    "TAC",
    "Todo task",
    "--status",
    "todo",
    "--json",
  ]);
  assert.equal(todo.code, 0, todo.stderr);
  const todoIssue = JSON.parse(todo.stdout) as { key: string };
  const todoKey = todoIssue.key;

  const humanList = await runCli(["issue", "list", "TAC", "--json"]);
  assert.equal(humanList.code, 0, humanList.stderr);
  const humanIssues = JSON.parse(humanList.stdout) as IssueJson[];
  const humanListed = humanIssues.find((issue) => issue.key === todoKey);
  assert.ok(humanListed, "expected the todo issue in the human list");
  assert.deepEqual(humanListed.allowedTransitions, ["backlog", "in_progress"]);

  const agentList = await runCli(
    ["issue", "list", "TAC", "--as-agent", "--json"],
    env,
  );
  assert.equal(agentList.code, 0, agentList.stderr);
  const agentIssues = JSON.parse(agentList.stdout) as IssueJson[];
  const agentListed = agentIssues.find((issue) => issue.key === todoKey);
  assert.ok(agentListed, "expected the todo issue in the agent list");
  assert.deepEqual(agentListed.allowedTransitions, ["in_progress"]);

  const humanShow = await runCli(["issue", "show", todoKey, "--json"]);
  assert.equal(humanShow.code, 0, humanShow.stderr);
  const humanShowPayload = JSON.parse(humanShow.stdout) as ShowPayload;
  assert.deepEqual(humanShowPayload.allowedTransitions, [
    "backlog",
    "in_progress",
  ]);

  const agentShow = await runCli(
    ["issue", "show", todoKey, "--as-agent", "--json"],
    env,
  );
  assert.equal(agentShow.code, 0, agentShow.stderr);
  const agentShowPayload = JSON.parse(agentShow.stdout) as ShowPayload;
  assert.deepEqual(agentShowPayload.allowedTransitions, ["in_progress"]);

  const missing = await runCli(["issue", "show", todoKey, "--as-agent"], {
    CURVED_AGENT_TOKEN: "",
  });
  assert.equal(missing.code, 1);
  assert.match(missing.stderr, /^not_authenticated: no agent token/);
  assert.equal(missing.stdout, "");
});
