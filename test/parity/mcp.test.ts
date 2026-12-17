import assert from "node:assert/strict";
import { test } from "node:test";
import {
  createParityDatabase,
  dropParityDatabase,
  resetParityDatabase,
  type ParityDatabase,
} from "./lib/db.ts";
import { runMcpSerialized, type McpRunResult } from "./lib/command.ts";
import { checkJsonGolden } from "./lib/golden.ts";
import { normalizeRawText, normalizeValue } from "./lib/normalize.ts";
import {
  seedAgent,
  seedIssue,
  seedProject,
  withSeed,
} from "./lib/seed.ts";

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
  create_project: "Create Project",
  delete_project: "Delete Project",
  get_me: "Get Me",
  get_project: "Get Project",
  list_issues: "List Issues",
  list_projects: "List Projects",
  move_feature: "Move Feature",
  move_issue: "Move Issue",
  set_issue_labels: "Set Issue Labels",
  unblock_issue: "Unblock Issue",
  update_issue: "Update Issue",
  update_project: "Update Project",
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
  create_project: "Create a project and return it. Requires a human credential.",
  delete_project:
    "Permanently delete a project with its issues, events, labels, relations, and features. Requires a human credential and the exact project key as confirmKey.",
  get_me: "Return the authenticated caller's actor.",
  get_project: "Read one project by key with its progress.",
  list_issues:
    "List issues with optional project, status, and feature filters; the feature filter requires a project.",
  list_projects:
    "List projects with progress, excluding archived projects unless includeArchived is true.",
  move_feature:
    "Move a feature along the closed planned, in_progress, and done graph. Requires a human credential.",
  move_issue:
    "Move an issue along a legal status edge for the authenticated caller.",
  set_issue_labels: "Replace an issue's label set. Requires a human credential.",
  unblock_issue:
    "Clear an issue's blocked reason and append an unblocked event. Requires a human credential.",
  update_issue:
    "Edit an issue's title, description, priority, spec flag, parent, or feature relation. Requires a human credential.",
  update_project:
    "Edit project fields, archive state, priority, or dates. Requires a human credential.",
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
      feature: { type: "integer", minimum: 1 },
      status: {
        type: "string",
        enum: ["backlog", "todo", "in_progress", "in_review", "done"],
      },
      spec: { type: "boolean" },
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
  create_project: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: PROJECT_KEY_PATTERN },
      name: { type: "string", minLength: 1, maxLength: 200 },
      summary: { type: "string", maxLength: 255 },
      description: { type: "string", maxLength: 20000 },
      status: {
        type: "string",
        enum: ["backlog", "planned", "in_progress", "paused", "completed", "canceled"],
      },
      priority: {
        anyOf: [
          { type: "integer", minimum: 1, maximum: 4 },
          { type: "null" },
        ],
      },
      startDate: { anyOf: [{ type: "string" }, { type: "null" }] },
      targetDate: { anyOf: [{ type: "string" }, { type: "null" }] },
    },
    required: ["key", "name"],
  },
  delete_project: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: PROJECT_KEY_PATTERN },
      confirmKey: { type: "string" },
    },
    required: ["key", "confirmKey"],
  },
  get_me: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {},
  },
  get_project: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: PROJECT_KEY_PATTERN },
    },
    required: ["key"],
  },
  list_issues: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      project: { type: "string", pattern: PROJECT_KEY_PATTERN },
      status: {
        type: "string",
        enum: ["backlog", "todo", "in_progress", "in_review", "done"],
      },
      feature: { type: "integer", minimum: 1 },
    },
  },
  list_projects: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      includeArchived: { type: "boolean" },
    },
  },
  move_feature: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      project: { type: "string", pattern: PROJECT_KEY_PATTERN },
      number: { type: "integer", minimum: 1 },
      status: {
        type: "string",
        enum: ["planned", "in_progress", "done"],
      },
    },
    required: ["project", "number", "status"],
  },
  move_issue: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
      to: {
        type: "string",
        enum: ["backlog", "todo", "in_progress", "in_review", "done"],
      },
      body: { type: "string" },
    },
    required: ["key", "to"],
  },
  set_issue_labels: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
      labels: {
        type: "array",
        items: { type: "string" },
      },
    },
    required: ["key", "labels"],
  },
  unblock_issue: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
    },
    required: ["key"],
  },
  update_issue: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: ISSUE_KEY_PATTERN },
      title: { type: "string", minLength: 1, maxLength: 500 },
      description: { type: "string" },
      priority: { type: "integer", minimum: 1, maximum: 4 },
      spec: { type: "boolean" },
      parent: {
        anyOf: [
          { type: "string", pattern: ISSUE_KEY_PATTERN },
          { type: "null" },
        ],
      },
      feature: {
        anyOf: [
          { type: "integer", minimum: 1 },
          { type: "null" },
        ],
      },
    },
    required: ["key"],
  },
  update_project: {
    type: "object",
    $schema: DRAFT_2020_12,
    properties: {
      key: { type: "string", pattern: PROJECT_KEY_PATTERN },
      name: { type: "string", minLength: 1, maxLength: 200 },
      summary: { type: "string", maxLength: 255 },
      description: { type: "string", maxLength: 20000 },
      status: {
        type: "string",
        enum: ["backlog", "planned", "in_progress", "paused", "completed", "canceled"],
      },
      priority: {
        anyOf: [
          { type: "integer", minimum: 1, maximum: 4 },
          { type: "null" },
        ],
      },
      startDate: { anyOf: [{ type: "string" }, { type: "null" }] },
      targetDate: { anyOf: [{ type: "string" }, { type: "null" }] },
      archived: { type: "boolean" },
    },
    required: ["key"],
  },
};

const BLANK_TOKEN_TEXT =
  'not_authenticated: no agent token: set CURVED_AGENT_TOKEN to a token created with "curved agent add <name>"';
const UNKNOWN_TOKEN = `crv_${"A".repeat(32)}`;
const HUMAN_UI_TOKEN = "human-ui-parity-token";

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
 * Feeds one input batch to the Rust `curved mcp` server through one stdio
 * session. The runner writes each id-bearing request and waits for exactly one
 * response before sending the next, so concurrent handler completion cannot
 * reorder stdout relative to the frozen transcript.
 */
function runSession(
  input: string[],
  env: Record<string, string>,
): Promise<McpRunResult> {
  return runMcpSerialized(input, {
    env: { CURVED_UI_TOKEN: "", ...env },
    timeoutMs: 60_000,
  });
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
    toolCall(32, "update_issue", {
      key: "TAC-4",
      parent: "TAC-5",
    }),
  ];
}

async function seedMain(database: ParityDatabase) {
  await resetParityDatabase(database);
  return withSeed(database, async (client) => {
    await seedProject(client, "TAC", "Tac");
    const created = await seedAgent(client, "alice");
    await seedIssue(client, {
      project: "TAC",
      title: "alpha ready",
      status: "todo",
      priority: 1,
    });
    await seedIssue(client, {
      project: "TAC",
      title: "beta ready",
      status: "todo",
      priority: 2,
    });
    await seedIssue(client, {
      project: "TAC",
      title: "gamma ready",
      status: "todo",
      priority: 3,
    });
    return { token: created.token };
  });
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
    const sessions: Record<string, SessionResult> = {};

    try {
      const { token } = await seedMain(database);
      const mainInput = mainSessionInput();
      const main = await runSession(mainInput, {
        DATABASE_URL: database.url,
        CURVED_AGENT_TOKEN: token,
      });
      const mainCanonical = canonicalSession(main);
      mainCanonical.input = mainInput;
      sessions.main = mainCanonical;
      assertFraming(main, Array.from({ length: 32 }, (_, index) => index + 1));
      assert.equal(main.stderr, "");
      assert.equal(main.code, 0);

      const humanInput = [
        initialize(1, "2025-06-18"),
        JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }),
        toolCall(2, "get_me", {}),
        toolCall(3, "update_issue", {
          key: "TAC-1",
          description: "human edited",
        }),
        toolCall(4, "update_issue", {
          key: "TAC-1",
          parent: "TAC-2",
        }),
        toolCall(5, "update_issue", {
          key: "TAC-1",
          description: "human edited again",
        }),
        toolCall(6, "update_issue", {
          key: "TAC-1",
          parent: null,
        }),
        toolCall(7, "update_issue", {
          key: "TAC-1",
          parent: "tac-2",
        }),
        toolCall(8, "update_issue", {
          key: "TAC-1",
          parent: 7,
        }),
        toolCall(9, "update_issue", {
          key: "TAC-1",
          parent: "TAC-1",
        }),
        toolCall(10, "get_issue", { key: "TAC-1" }),
      ];
      await resetParityDatabase(database);
      const humanSeed = await seedMain(database);
      const human = await runSession(humanInput, {
        DATABASE_URL: database.url,
        CURVED_UI_TOKEN: HUMAN_UI_TOKEN,
        CURVED_AGENT_TOKEN: humanSeed.token,
      });
      const humanCanonical = canonicalSession(human);
      humanCanonical.input = humanInput;
      sessions["human-token"] = humanCanonical;
      assertFraming(human, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
      assert.equal(human.stderr, "");
      assert.equal(human.code, 0);

      const humanMessages = human.lines.map(parseMessage);
      assert.equal(
        human.lines.length,
        10,
        "human session must emit initialize plus one response per tool call",
      );
      assert.deepEqual(successPayload(messageAt(humanMessages, 1)), {
        actor: { type: "human", name: null },
      });
      const humanUpdated = successPayload(messageAt(humanMessages, 2));
      assert.equal(humanUpdated.key, "TAC-1");
      assert.equal(humanUpdated.projectKey, "TAC");
      assert.equal(humanUpdated.number, 1);
      assert.equal(humanUpdated.title, "alpha ready");
      assert.equal(humanUpdated.description, "human edited");
      assert.equal(humanUpdated.status, "todo");
      assert.equal(humanUpdated.priority, 1);
      assert.equal(humanUpdated.parentKey, null);
      assert.equal(humanUpdated.parentId, null);

      const humanParentSet = successPayload(messageAt(humanMessages, 3));
      assert.equal(humanParentSet.key, "TAC-1");
      assert.equal(humanParentSet.parentKey, "TAC-2");
      assert.equal(humanParentSet.parentId, 2);

      const humanParentOmitted = successPayload(messageAt(humanMessages, 4));
      assert.equal(humanParentOmitted.description, "human edited again");
      assert.equal(humanParentOmitted.parentKey, "TAC-2");
      assert.equal(humanParentOmitted.parentId, 2);

      const humanParentCleared = successPayload(messageAt(humanMessages, 5));
      assert.equal(humanParentCleared.key, "TAC-1");
      assert.equal(humanParentCleared.parentKey, null);
      assert.equal(humanParentCleared.parentId, null);

      assertInputValidation(
        messageAt(humanMessages, 6),
        "update_issue",
        `parent: issue key must match ${ISSUE_KEY_MESSAGE}`,
      );
      assertInputValidation(
        messageAt(humanMessages, 7),
        "update_issue",
        "parent: Invalid input: expected string, received number",
      );
      assert.equal(
        errorText(messageAt(humanMessages, 8)),
        'validation: issue "TAC-1" cannot be its own parent',
      );

      const humanFetched = successPayload(messageAt(humanMessages, 9));
      const humanFetchedIssue = humanFetched.issue as Record<string, unknown>;
      assert.equal(humanFetchedIssue.key, "TAC-1");
      assert.equal(humanFetchedIssue.parentKey, null);
      assert.equal(humanFetchedIssue.parentId, null);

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
      assert.equal(tools.length, 24);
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
      assert.equal(
        errorText(at(32)),
        "forbidden_transition: this action is restricted to humans",
      );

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
      await dropParityDatabase(database);
    }
  },
);
