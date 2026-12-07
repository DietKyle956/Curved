import assert from "node:assert/strict";
import { test } from "node:test";
import {
  createParityDatabase,
  dropParityDatabase,
  resetParityDatabase,
  type ParityDatabase,
} from "./lib/db.ts";
import {
  mcpCommand,
  runMcp,
  type McpRunResult,
} from "./lib/command.ts";
import { checkJsonGolden } from "./lib/golden.ts";
import { normalizeRawText, normalizeValue } from "./lib/normalize.ts";
import { createDatabase } from "../../src/adapters/postgres/pool.ts";
import { createPorts } from "../../src/adapters/postgres/ports.ts";
import { createAgent } from "../../src/application/agents.ts";
import { createIssue } from "../../src/application/issues.ts";
import type { Ports } from "../../src/application/ports.ts";
import { createProject } from "../../src/application/projects.ts";

const TOOL_NAMES = [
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
] as const;

const TOOL_TITLES: Record<string, string> = {
  add_relation: "Add Blocking Relation",
  claim_next: "Claim Next Issue",
  comment: "Comment on Issue",
  create_feature: "Create Feature",
  create_issue: "Create Issue",
  get_issue: "Get Issue",
  list_features: "List Features",
  list_ready: "List Ready Issues",
  mark_blocked: "Mark Issue Blocked",
  release_claim: "Release Claim",
  remove_relation: "Remove Blocking Relation",
  submit_for_review: "Submit for Review",
};

const TOOL_DESCRIPTIONS: Record<string, string> = {
  add_relation:
    "Record that the blocking issue blocks the blocked issue and return the blocked issue. Works on any existing issue in any project; no claim is required.",
  claim_next:
    "Claim the highest-priority ready issue for the authenticated agent and return the issue with its timeline.",
  comment: "Append a comment event to an issue.",
  create_feature: "Create a planned feature in a project and return it.",
  create_issue: "Create an issue in a project and return the new issue.",
  get_issue: "Read one issue by key together with its event timeline.",
  list_features:
    "List a project's numbered features in number order, optionally filtered by status.",
  list_ready:
    "List ready issues, optionally for one project, plus the authenticated agent's active claims (one per occupied project).",
  mark_blocked:
    "Block the authenticated agent's claimed issue with a reason, return it to Todo, and clear the claim.",
  release_claim:
    "Release the authenticated agent's claim and return the issue to the ready backlog.",
  remove_relation:
    "Remove the blocking relation from the blocking issue to the blocked issue and return the blocked issue.",
  submit_for_review:
    "Submit the authenticated agent's claimed issue for review with a summary.",
};

const DRAFT_2020_12 = "https://json-schema.org/draft/2020-12/schema";
const ISSUE_KEY_PATTERN = "^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$";
// The MCP validation message is pinned text and omits the capture groups.
const ISSUE_KEY_MESSAGE = "^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$";
const PROJECT_KEY_PATTERN = "^[A-Z][A-Z0-9]{1,9}$";

const TOOL_SCHEMAS: Record<string, Record<string, unknown>> = {
  add_relation: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      blocked: { type: "string", pattern: ISSUE_KEY_PATTERN },
      blocking: { type: "string", pattern: ISSUE_KEY_PATTERN },
    },
    required: ["blocked", "blocking"],
  },
  claim_next: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      project: { type: "string", pattern: PROJECT_KEY_PATTERN },
    },
  },
  comment: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
      body: { type: "string", minLength: 1 },
    },
    required: ["key", "body"],
  },
  create_feature: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      project: { type: "string", pattern: PROJECT_KEY_PATTERN },
      title: { type: "string", minLength: 1, maxLength: 200 },
      description: { type: "string" },
    },
    required: ["project", "title"],
  },
  create_issue: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      project: { type: "string", pattern: PROJECT_KEY_PATTERN },
      title: { type: "string", minLength: 1, maxLength: 500 },
      description: { type: "string" },
      priority: { type: "integer", minimum: 1, maximum: 4 },
      parent: { type: "string", pattern: ISSUE_KEY_PATTERN },
    },
    required: ["project", "title"],
  },
  get_issue: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
    },
    required: ["key"],
  },
  list_features: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      project: { type: "string", pattern: PROJECT_KEY_PATTERN },
      status: {
        type: "string",
        enum: ["planned", "in_progress", "done"],
      },
    },
    required: ["project"],
  },
  list_ready: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      project: { type: "string", pattern: PROJECT_KEY_PATTERN },
    },
  },
  mark_blocked: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
      reason: { type: "string", minLength: 1 },
    },
    required: ["key", "reason"],
  },
  release_claim: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
    },
    required: ["key"],
  },
  remove_relation: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      blocked: { type: "string", pattern: ISSUE_KEY_PATTERN },
      blocking: { type: "string", pattern: ISSUE_KEY_PATTERN },
    },
    required: ["blocked", "blocking"],
  },
  submit_for_review: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
      summary: { type: "string", minLength: 1 },
    },
    required: ["key", "summary"],
  },
};

const BLANK_TOKEN_TEXT =
  'not_authenticated: no agent token: set CURVED_AGENT_TOKEN to a token created with "node src/composition/cli.ts agent add <name>"';
const UNKNOWN_TOKEN = `crv_${"A".repeat(32)}`;

interface JsonRpcMessage {
  jsonrpc: string;
  id?: number;
  result?: Record<string, unknown>;
  error?: { code: number; message: string };
}

interface SessionResult {
  input: string[];
  output: string[];
  stderr: string;
  code: number | null;
}

/**
 * `runMcp` writes every line and closes stdin in the same tick. The SDK aborts
 * requests that are still in flight when stdin ends, so a multi-request batch
 * would lose every response whose handler is not synchronous. A real client
 * keeps stdin open until it has read the responses. This client-side pump
 * forwards one request, waits for its id, then forwards the next; protocol
 * bytes are unchanged. Notifications and unparseable lines produce no response
 * and are forwarded immediately.
 */
const SERIALIZING_WRAPPER = `
import { spawn } from "node:child_process";
const child = spawn(process.env.PARITY_MCP_REAL_BIN, JSON.parse(process.env.PARITY_MCP_REAL_ARGS), {
  env: process.env,
  stdio: ["pipe", "pipe", "pipe"],
});
let inputBuffer = "";
let outputBuffer = "";
const pending = [];
let inFlight = false;
let inputEnded = false;
let closing = false;
function expectsResponse(line) {
  try {
    const message = JSON.parse(line);
    return message !== null && typeof message === "object" && typeof message.id === "number";
  } catch {
    return false;
  }
}
function finish() {
  if (closing) return;
  closing = true;
  child.stdin.end();
}
function pump() {
  if (closing || inFlight) return;
  while (pending.length > 0) {
    const line = pending.shift();
    if (expectsResponse(line)) {
      inFlight = true;
      child.stdin.write(line + "\\n");
      return;
    }
    child.stdin.write(line + "\\n");
  }
  if (inputEnded) finish();
}
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  inputBuffer += chunk;
  for (;;) {
    const index = inputBuffer.indexOf("\\n");
    if (index === -1) break;
    const line = inputBuffer.slice(0, index);
    inputBuffer = inputBuffer.slice(index + 1);
    if (line !== "") pending.push(line);
  }
  pump();
});
process.stdin.on("end", () => {
  inputEnded = true;
  if (inputBuffer !== "") {
    pending.push(inputBuffer);
    inputBuffer = "";
  }
  pump();
});
child.stdout.setEncoding("utf8");
child.stdout.on("data", (chunk) => {
  process.stdout.write(chunk);
  outputBuffer += chunk;
  for (;;) {
    const index = outputBuffer.indexOf("\\n");
    if (index === -1) break;
    const line = outputBuffer.slice(0, index);
    outputBuffer = outputBuffer.slice(index + 1);
    if (expectsResponse(line)) {
      inFlight = false;
      pump();
    }
  }
});
child.stderr.pipe(process.stderr);
child.on("close", (code) => {
  process.exitCode = code ?? 1;
});
child.on("error", (error) => {
  process.stderr.write(String(error) + "\\n");
  process.exitCode = 1;
});
`;

async function runSession(
  input: string[],
  env: Record<string, string>,
): Promise<McpRunResult> {
  const real = mcpCommand();
  const previousBin = process.env.CURVED_MCP_BIN;
  const previousArgs = process.env.CURVED_MCP_ARGS;
  process.env.CURVED_MCP_BIN = process.execPath;
  process.env.CURVED_MCP_ARGS = JSON.stringify([
    "--input-type=module",
    "-e",
    SERIALIZING_WRAPPER,
  ]);
  try {
    return await runMcp(input, {
      env: {
        ...env,
        PARITY_MCP_REAL_BIN: real.bin,
        PARITY_MCP_REAL_ARGS: JSON.stringify(real.args),
      },
      timeoutMs: 60_000,
    });
  } finally {
    if (previousBin === undefined) {
      delete process.env.CURVED_MCP_BIN;
    } else {
      process.env.CURVED_MCP_BIN = previousBin;
    }
    if (previousArgs === undefined) {
      delete process.env.CURVED_MCP_ARGS;
    } else {
      process.env.CURVED_MCP_ARGS = previousArgs;
    }
  }
}

interface TextBlock {
  type: "text";
  text: string;
}

function isTextBlock(value: unknown): value is TextBlock {
  if (
    value === null ||
    typeof value !== "object" ||
    !("type" in value) ||
    value.type !== "text" ||
    !("text" in value)
  ) {
    return false;
  }
  return typeof value.text === "string";
}

/**
 * Canonical text for one stdout line. Timestamps and tokens are normalized
 * recursively, including the pretty-printed JSON inside a success text block
 * (that payload is a JSON string at the protocol layer). Error text is parsed
 * and left byte-for-byte. The `tools/list` result has its object keys sorted
 * recursively because MCP key order is not semantic.
 */
function canonicalLine(line: string): string {
  const message = JSON.parse(line) as JsonRpcMessage;
  const result = message.result;
  if (result !== undefined && Array.isArray(result.content)) {
    for (const block of result.content) {
      if (!isTextBlock(block)) {
        continue;
      }
      try {
        const payload: unknown = JSON.parse(block.text);
        if (payload !== null && typeof payload === "object") {
          block.text = JSON.stringify(normalizeValue(payload), null, 2);
        }
      } catch {
        // Not a JSON payload: a service or validation error. Keep it exact.
      }
    }
  }

  let normalized: unknown = normalizeValue(message);
  if (
    normalized !== null &&
    typeof normalized === "object" &&
    !Array.isArray(normalized) &&
    "result" in normalized &&
    normalized.result !== null &&
    typeof normalized.result === "object" &&
    !Array.isArray(normalized.result) &&
    "tools" in normalized.result &&
    Array.isArray(normalized.result.tools)
  ) {
    normalized = sortKeysDeep(normalized);
  }
  return JSON.stringify(normalized);
}

function sortKeysDeep(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map((entry) => sortKeysDeep(entry));
  }
  if (value !== null && typeof value === "object") {
    const record = value as Record<string, unknown>;
    const sorted: Record<string, unknown> = {};
    for (const key of Object.keys(record).sort()) {
      sorted[key] = sortKeysDeep(record[key]);
    }
    return sorted;
  }
  return value;
}

function canonicalSession(result: McpRunResult): SessionResult {
  for (const line of result.lines) {
    const parsed: unknown = JSON.parse(line);
    assert.equal(
      parsed !== null && typeof parsed === "object" && !Array.isArray(parsed),
      true,
      `stdout line is not a JSON object: ${line}`,
    );
  }
  return {
    input: [],
    output: result.lines.map(canonicalLine),
    stderr: normalizeRawText(result.stderr),
    code: result.code,
  };
}

function parseMessage(line: string): JsonRpcMessage {
  return JSON.parse(line) as JsonRpcMessage;
}

function messageAt(messages: JsonRpcMessage[], index: number): JsonRpcMessage {
  const message = messages[index];
  assert.ok(message, `missing message at index ${index}`);
  return message;
}

function contentText(message: JsonRpcMessage): string {
  const result = message.result;
  assert.ok(result !== undefined, "expected a result");
  const content = result.content;
  assert.ok(Array.isArray(content) && content.length === 1);
  const block = content[0];
  assert.ok(isTextBlock(block), "tool result must contain one text block");
  return block.text;
}

function protocolVersionOf(message: JsonRpcMessage): unknown {
  return message.result?.protocolVersion;
}

function successPayload(message: JsonRpcMessage): Record<string, unknown> {
  const result = message.result;
  assert.ok(result !== undefined, "expected a result");
  assert.equal(result.isError, undefined, "success result must omit isError");
  assert.equal(
    "structuredContent" in result,
    false,
    "success result must omit structuredContent",
  );
  return JSON.parse(contentText(message)) as Record<string, unknown>;
}

function errorText(message: JsonRpcMessage): string {
  const result = message.result;
  assert.ok(result !== undefined, "expected a result");
  assert.equal(result.isError, true, "error result must set isError");
  assert.equal("structuredContent" in result, false);
  return contentText(message);
}

function assertInputValidation(
  message: JsonRpcMessage,
  tool: string,
  detail: string,
): void {
  assert.equal(
    errorText(message),
    `Input validation error: Invalid arguments for tool ${tool}: ${detail}`,
  );
}

function toolCall(id: number, name: string, args: Record<string, unknown> = {}) {
  return JSON.stringify({
    jsonrpc: "2.0",
    id,
    method: "tools/call",
    params: { name, arguments: args },
  });
}

function initialize(id: number, protocolVersion: string): string {
  return JSON.stringify({
    jsonrpc: "2.0",
    id,
    method: "initialize",
    params: {
      protocolVersion,
      capabilities: {},
      clientInfo: { name: "curved-parity", version: "0.0.0" },
    },
  });
}

function mainSessionInput(): string[] {
  return [
    initialize(1, "2025-06-18"),
    JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }),
    JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} }),
    toolCall(3, "create_issue", {
      project: "TAC",
      title: "first created",
      description: "created by the golden session",
      priority: 2,
    }),
    toolCall(4, "create_issue", {
      project: "TAC",
      title: "second created",
    }),
    toolCall(5, "create_issue", {
      project: "TAC",
      title: "child of first created",
      parent: "TAC-4",
    }),
    toolCall(6, "create_feature", {
      project: "TAC",
      title: "golden feature",
      description: "feature description",
    }),
    toolCall(7, "list_features", { project: "TAC" }),
    toolCall(8, "get_issue", { key: "TAC-4" }),
    toolCall(9, "comment", { key: "TAC-4", body: "golden comment" }),
    toolCall(10, "add_relation", { blocked: "TAC-5", blocking: "TAC-4" }),
    toolCall(11, "remove_relation", { blocked: "TAC-5", blocking: "TAC-4" }),
    toolCall(12, "claim_next"),
    toolCall(13, "list_ready"),
    toolCall(14, "mark_blocked", {
      key: "TAC-1",
      reason: "dependency waiting",
    }),
    toolCall(15, "claim_next"),
    toolCall(16, "release_claim", { key: "TAC-2" }),
    toolCall(17, "claim_next"),
    toolCall(18, "submit_for_review", {
      key: "TAC-2",
      summary: "ready for review",
    }),
    toolCall(19, "list_ready"),
    toolCall(20, "get_issue", { key: "TAC-99" }),
    toolCall(21, "get_issue", { key: "tac-1" }),
    toolCall(22, "get_issue"),
    toolCall(23, "create_issue", {
      project: "TAC",
      title: "priority too high",
      priority: 5,
    }),
    toolCall(24, "create_issue", { project: "TAC", title: 123 }),
    toolCall(25, "create_issue", { project: "TAC" }),
    toolCall(26, "create_feature", { project: "TAC", title: "   " }),
    toolCall(27, "list_features", { project: "TAC", status: "bogus" }),
    toolCall(28, "comment", { key: "TAC-4", body: "   " }),
    toolCall(29, "add_relation", { blocked: "TAC-4", blocking: "TAC-4" }),
    toolCall(30, "mark_blocked", { key: "TAC-4", reason: "no claim" }),
    toolCall(31, "nope"),
  ];
}

async function seedMain(database: ParityDatabase, ports: Ports) {
  await resetParityDatabase(database);
  await createProject(ports, { key: "TAC", name: "Tac" });
  const created = await createAgent(ports, "alice");
  await createIssue(ports, {
    project: "TAC",
    title: "alpha ready",
    status: "todo",
    priority: 1,
  });
  await createIssue(ports, {
    project: "TAC",
    title: "beta ready",
    status: "todo",
    priority: 2,
  });
  await createIssue(ports, {
    project: "TAC",
    title: "gamma ready",
    status: "todo",
    priority: 3,
  });
  return { token: created.token };
}

function assertFraming(result: McpRunResult, expectedIds: number[]): void {
  assert.equal(
    result.lines.length,
    expectedIds.length,
    "one stdout line per request",
  );
  const ids: number[] = [];
  for (const line of result.lines) {
    const message = parseMessage(line);
    assert.equal(message.jsonrpc, "2.0");
    assert.equal(typeof message.id, "number");
    ids.push(message.id as number);
  }
  assert.deepEqual(ids, expectedIds);
}

test(
  "MCP golden sessions over raw NDJSON",
  { timeout: 180_000 },
  async () => {
    const database = await createParityDatabase("MCP");
    const raw = createDatabase(database.url);
    const ports = createPorts(raw);
    const sessions: Record<string, SessionResult> = {};

    try {
      const { token } = await seedMain(database, ports);
      const mainInput = mainSessionInput();
      const main = await runSession(mainInput, {
        DATABASE_URL: database.url,
        CURVED_AGENT_TOKEN: token,
      });
      const mainCanonical = canonicalSession(main);
      mainCanonical.input = mainInput;
      sessions.main = mainCanonical;
      assertFraming(main, Array.from({ length: 31 }, (_, index) => index + 1));
      assert.equal(main.stderr, "");
      assert.equal(main.code, 0);

      const blankInput = [
        initialize(1, "2025-06-18"),
        toolCall(2, "get_issue", { key: "TAC-1" }),
      ];
      await resetParityDatabase(database);
      const blank = await runSession(blankInput, {
        DATABASE_URL: database.url,
        CURVED_AGENT_TOKEN: "",
      });
      const blankCanonical = canonicalSession(blank);
      blankCanonical.input = blankInput;
      sessions["blank-token"] = blankCanonical;
      assertFraming(blank, [1, 2]);
      assert.equal(blank.stderr, "");
      assert.equal(blank.code, 0);

      const unknownInput = [
        initialize(1, "2025-06-18"),
        toolCall(2, "get_issue", { key: "TAC-1" }),
      ];
      await resetParityDatabase(database);
      const unknown = await runSession(unknownInput, {
        DATABASE_URL: database.url,
        CURVED_AGENT_TOKEN: UNKNOWN_TOKEN,
      });
      const unknownCanonical = canonicalSession(unknown);
      unknownCanonical.input = unknownInput;
      sessions["unknown-token"] = unknownCanonical;
      assertFraming(unknown, [1, 2]);
      assert.equal(unknown.stderr, "");
      assert.equal(unknown.code, 0);

      const badJsonInput = ["{oops", initialize(1, "2025-06-18")];
      await resetParityDatabase(database);
      const badJson = await runSession(badJsonInput, {
        DATABASE_URL: database.url,
        CURVED_AGENT_TOKEN: "",
      });
      const badJsonCanonical = canonicalSession(badJson);
      badJsonCanonical.input = badJsonInput;
      sessions["bad-json"] = badJsonCanonical;
      assertFraming(badJson, [1]);
      assert.equal(badJson.stderr, "");
      assert.equal(badJson.code, 0);

      const nonRpcInput = [
        JSON.stringify({ hello: "world" }),
        initialize(1, "2025-06-18"),
      ];
      await resetParityDatabase(database);
      const nonRpc = await runSession(nonRpcInput, {
        DATABASE_URL: database.url,
        CURVED_AGENT_TOKEN: "",
      });
      const nonRpcCanonical = canonicalSession(nonRpc);
      nonRpcCanonical.input = nonRpcInput;
      sessions["valid-json-non-rpc"] = nonRpcCanonical;
      assertFraming(nonRpc, [1]);
      assert.equal(nonRpc.code, 0);

      const unsupportedInput = [initialize(1, "1999-01-01")];
      await resetParityDatabase(database);
      const unsupported = await runSession(unsupportedInput, {
        DATABASE_URL: database.url,
        CURVED_AGENT_TOKEN: "",
      });
      const unsupportedCanonical = canonicalSession(unsupported);
      unsupportedCanonical.input = unsupportedInput;
      sessions["unsupported-protocol"] = unsupportedCanonical;
      assertFraming(unsupported, [1]);
      assert.equal(unsupported.stderr, "");
      assert.equal(unsupported.code, 0);

      await checkJsonGolden("mcp.json", { sessions });

      const messages = main.lines.map(parseMessage);
      const byId = new Map<number, JsonRpcMessage>(
        messages.map((message) => [message.id as number, message]),
      );
      const at = (id: number): JsonRpcMessage => {
        const message = byId.get(id);
        assert.ok(message, `missing response id ${id}`);
        return message;
      };

      // initialize
      const initialized = at(1);
      assert.equal(initialized.error, undefined);
      const initResult = initialized.result as Record<string, unknown>;
      assert.equal(initResult.protocolVersion, "2025-06-18");
      assert.deepEqual(initResult.capabilities, {
        tools: { listChanged: true },
      });
      assert.deepEqual(initResult.serverInfo, {
        name: "curved",
        version: "0.0.0",
      });

      // tools/list: fixed count, order, titles, descriptions, and schemas.
      const listed = at(2);
      assert.equal(listed.error, undefined);
      const rawTools = listed.result?.tools;
      assert.ok(Array.isArray(rawTools));
      // Each entry is asserted field by field below.
      const tools = rawTools as Record<string, unknown>[];
      assert.equal(tools.length, 12);
      assert.deepEqual(
        tools.map((tool) => tool.name),
        [...TOOL_NAMES],
      );
      for (const [index, name] of TOOL_NAMES.entries()) {
        const tool = tools[index];
        assert.ok(tool, `missing tool ${name}`);
        assert.deepEqual(Object.keys(tool).sort(), [
          "description",
          "inputSchema",
          "name",
          "title",
        ]);
        assert.equal(tool.name, name);
        assert.equal(tool.title, TOOL_TITLES[name]);
        assert.equal(tool.description, TOOL_DESCRIPTIONS[name]);
        const schema = tool.inputSchema as Record<string, unknown>;
        assert.equal(schema.$schema, DRAFT_2020_12);
        assert.deepEqual(schema, TOOL_SCHEMAS[name]);
      }

      // Success payloads: one text block, no isError, no structuredContent.
      const created = successPayload(at(3));
      assert.equal(created.key, "TAC-4");
      assert.equal(created.number, 4);
      assert.equal(created.status, "backlog");
      assert.equal(created.priority, 2);
      assert.equal(created.description, "created by the golden session");
      assert.equal(created.isSpec, false);
      assert.equal(created.parentKey, null);
      assert.equal(created.claimedBy, null);
      assert.deepEqual(created.relations, { blocks: [], blockedBy: [] });

      const second = successPayload(at(4));
      assert.equal(second.key, "TAC-5");
      assert.equal(second.priority, 3);

      const child = successPayload(at(5));
      assert.equal(child.key, "TAC-6");
      assert.equal(child.parentKey, "TAC-4");
      assert.equal(child.parentId, 4);

      const feature = successPayload(at(6));
      assert.equal(feature.projectKey, "TAC");
      assert.equal(feature.number, 1);
      assert.equal(feature.title, "golden feature");
      assert.equal(feature.description, "feature description");
      assert.equal(feature.status, "planned");
      assert.deepEqual(feature.allowedTransitions, ["in_progress"]);

      const features = successPayload(at(7)) as {
        features: Record<string, unknown>[];
      };
      assert.equal(features.features.length, 1);
      assert.equal(features.features[0]?.number, 1);

      const timeline = successPayload(at(8)) as {
        issue: Record<string, unknown>;
        events: Record<string, unknown>[];
        children: Record<string, unknown>[];
      };
      assert.equal(timeline.issue.key, "TAC-4");
      assert.equal(timeline.events.length, 1);
      assert.equal(timeline.events[0]?.kind, "created");
      assert.equal(timeline.events[0]?.actorType, "agent");
      assert.equal(timeline.events[0]?.toStatus, "backlog");
      assert.equal(timeline.events[0]?.body, null);
      assert.deepEqual(
        timeline.children.map((entry) => entry.key),
        ["TAC-6"],
      );

      const comment = successPayload(at(9));
      assert.equal(comment.kind, "comment");
      assert.equal(comment.actorType, "agent");
      assert.equal(comment.fromStatus, null);
      assert.equal(comment.toStatus, null);
      assert.equal(comment.body, "golden comment");

      const related = successPayload(at(10));
      assert.equal(related.key, "TAC-5");
      assert.deepEqual(related.relations, {
        blocks: [],
        blockedBy: ["TAC-4"],
      });

      const unrelated = successPayload(at(11));
      assert.deepEqual(unrelated.relations, { blocks: [], blockedBy: [] });

      const claimed = successPayload(at(12)) as {
        issue: Record<string, unknown>;
        events: Record<string, unknown>[];
      };
      assert.equal(claimed.issue.key, "TAC-1");
      assert.equal(claimed.issue.status, "in_progress");
      assert.equal(claimed.issue.claimedBy, "alice");
      const claimEvent = claimed.events.at(-1);
      assert.equal(claimEvent?.kind, "claim");
      assert.equal(claimEvent?.toStatus, "in_progress");

      const readyAfterClaim = successPayload(at(13)) as {
        ready: Record<string, unknown>[];
        busy: string[];
      };
      assert.deepEqual(
        readyAfterClaim.ready.map((issue) => issue.key),
        ["TAC-2", "TAC-3"],
      );
      assert.deepEqual(readyAfterClaim.busy, ["TAC-1"]);

      const blocked = successPayload(at(14));
      assert.equal(blocked.key, "TAC-1");
      assert.equal(blocked.status, "todo");
      assert.equal(blocked.blockedReason, "dependency waiting");
      assert.equal(blocked.claimedBy, null);
      assert.deepEqual(blocked.allowedTransitions, ["in_progress"]);

      const secondClaim = successPayload(at(15)) as {
        issue: Record<string, unknown>;
      };
      assert.equal(secondClaim.issue.key, "TAC-2");
      assert.equal(secondClaim.issue.status, "in_progress");
      assert.equal(secondClaim.issue.claimedBy, "alice");

      const released = successPayload(at(16));
      assert.equal(released.key, "TAC-2");
      assert.equal(released.status, "todo");
      assert.equal(released.claimedBy, null);
      assert.equal(released.blockedReason, null);

      const reclaimed = successPayload(at(17)) as {
        issue: Record<string, unknown>;
      };
      assert.equal(reclaimed.issue.key, "TAC-2");
      assert.equal(reclaimed.issue.status, "in_progress");
      assert.equal(reclaimed.issue.claimedBy, "alice");

      const review = successPayload(at(18));
      assert.equal(review.key, "TAC-2");
      assert.equal(review.status, "in_review");
      assert.equal(review.claimedBy, "alice");
      assert.deepEqual(review.allowedTransitions, []);

      const readyBeforeReview = successPayload(at(19)) as {
        ready: Record<string, unknown>[];
        busy: string[];
      };
      assert.deepEqual(
        readyBeforeReview.ready.map((issue) => issue.key),
        ["TAC-3"],
      );
      assert.deepEqual(readyBeforeReview.busy, ["TAC-2"]);

      // Service failures.
      assert.equal(
        errorText(at(20)),
        'not_found: issue "TAC-99" not found',
      );
      assert.match(errorText(at(20)), /^not_found: .+/);
      assert.equal(
        errorText(at(26)),
        "validation: feature title must not be empty",
      );
      assert.match(errorText(at(26)), /^validation: .+/);
      assert.equal(
        errorText(at(28)),
        "validation: comment body must not be empty",
      );
      assert.equal(
        errorText(at(29)),
        'validation: issue "TAC-4" cannot block itself',
      );
      assert.equal(
        errorText(at(30)),
        'forbidden_transition: agent "alice" may not block issue "TAC-4" claimed by "null"',
      );
      assert.match(errorText(at(30)), /^forbidden_transition: .+/);

      // Exact validation text.
      assertInputValidation(
        at(21),
        "get_issue",
        `key: issue key must match ${ISSUE_KEY_MESSAGE}`,
      );
      assertInputValidation(
        at(22),
        "get_issue",
        "key: Invalid input: expected string, received undefined",
      );
      assertInputValidation(
        at(23),
        "create_issue",
        "priority: Too big: expected number to be <=4",
      );
      assertInputValidation(
        at(24),
        "create_issue",
        "title: Invalid input: expected string, received number",
      );
      assertInputValidation(
        at(25),
        "create_issue",
        "title: Invalid input: expected string, received undefined",
      );
      assertInputValidation(
        at(27),
        "list_features",
        'status: Invalid option: expected one of "planned"|"in_progress"|"done"',
      );

      // Unknown tool is a JSON-RPC error, not a tool result.
      const unknownTool = at(31);
      assert.equal(unknownTool.result, undefined);
      assert.deepEqual(unknownTool.error, {
        code: -32602,
        message: "Tool nope not found",
      });

      // Blank token hint.
      const blankMessages = blank.lines.map(parseMessage);
      assert.equal(
        protocolVersionOf(messageAt(blankMessages, 0)),
        "2025-06-18",
      );
      assert.equal(errorText(messageAt(blankMessages, 1)), BLANK_TOKEN_TEXT);

      // Unknown token.
      const unknownMessages = unknown.lines.map(parseMessage);
      assert.equal(
        protocolVersionOf(messageAt(unknownMessages, 0)),
        "2025-06-18",
      );
      assert.equal(
        errorText(messageAt(unknownMessages, 1)),
        "not_authenticated: agent token is not valid",
      );

      // Bad JSON is skipped silently and does not poison the session.
      const badJsonMessages = badJson.lines.map(parseMessage);
      assert.equal(
        protocolVersionOf(messageAt(badJsonMessages, 0)),
        "2025-06-18",
      );

      // Valid JSON that is not JSON-RPC writes one diagnostic and continues.
      const nonRpcMessages = nonRpc.lines.map(parseMessage);
      assert.equal(
        protocolVersionOf(messageAt(nonRpcMessages, 0)),
        "2025-06-18",
      );
      assert.equal(nonRpc.stderr.startsWith("curved mcp: "), true);
      assert.equal(
        nonRpc.stderr.split("curved mcp:").length - 1,
        1,
        "exactly one diagnostic message",
      );

      // Unsupported protocol version falls back to the first legacy version.
      const unsupportedMessages = unsupported.lines.map(parseMessage);
      assert.equal(
        protocolVersionOf(messageAt(unsupportedMessages, 0)),
        "2025-11-25",
      );
    } finally {
      await raw.close();
      await dropParityDatabase(database);
    }
  },
);
