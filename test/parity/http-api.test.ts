import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { test } from "node:test";
import { createDatabase } from "../../src/adapters/postgres/pool.ts";
import { createPorts } from "../../src/adapters/postgres/ports.ts";
import { createAgent } from "../../src/application/agents.ts";
import { createIssue } from "../../src/application/issues.ts";
import { createProject } from "../../src/application/projects.ts";
import {
  rustServerCommand,
  startServer,
  type ServerHandle,
} from "./lib/command.ts";
import {
  resetParityDatabase,
  withParityDatabase,
} from "./lib/db.ts";
import { checkJsonGolden, PARITY_UPDATE } from "./lib/golden.ts";
import {
  captureResponse,
  diff,
  type CapturedResponse,
} from "./lib/normalize.ts";

const UI_TOKEN = "parity-ui-token";
const WEBHOOK_SECRET = "parity-webhook-secret";

/** Golden step ids for the four B4 issue writes, by action family. */
const ISSUE_WRITE_STEP = /^issues\.(?:create|patch|labels|unblock)\./;

/** Golden step ids for the B5 agent flow: issue actions and claims. */
const AGENT_FLOW_STEP =
  /^(?:issues\.(?:transition|comments|relations|block|release)|claims\.next)\./;

/** Golden step ids for the B7 GitHub webhook slice. */
const WEBHOOK_STEP = /^webhook\./;

/** Golden step ids for the B10 passkey slice. */
const PASSKEY_STEP = /^passkeys\./;

/** The exact signature header value Node and Rust both verify. */
function githubSignature(rawBody: string): string {
  const digest = createHmac("sha256", WEBHOOK_SECRET)
    .update(rawBody, "utf8")
    .digest("hex");
  return `sha256=${digest}`;
}

type AuthLane = "agent" | "human-bearer" | "human-cookie" | "none";

interface Step extends CapturedResponse {
  id: string;
  method: string;
  path: string;
  auth: AuthLane;
}

interface ErrorResponse {
  error: { code: string; message: string };
}

interface IssueResponse {
  issue: { key: string; status: string };
}

interface IssueTimelineResponse {
  issue: { key: string; status: string };
  events: {
    kind: string;
    actorType: string;
    fromStatus: string | null;
    toStatus: string | null;
    body: string | null;
  }[];
}

interface FeatureResponse {
  feature: { number: number; status: string };
}

interface ProjectResponse {
  project: { priority: number | null; archivedAt: string | null };
}

interface ProjectListResponse {
  projects: { key: string }[];
}

interface PasskeyListResponse {
  passkeys: { id: string; usable: boolean }[];
}

interface PasskeyOptionsResponse {
  challengeId: string;
}

interface RawCall {
  captured: CapturedResponse;
  setCookie: string | null;
}

/**
 * The B4 issue writes: POST on exactly `/api/issues`, PATCH on
 * `/api/issues/<one segment>`, and POST on `/api/issues/<one segment>/labels`
 * or `/api/issues/<one segment>/unblock`. This is the exact segment mirror of
 * the `@issue_create`, `@issue_patch`, and `@issue_actions` matchers in
 * `deploy/routes.caddy`, so an extra segment, any other action, or any other
 * method under `/api/issues` stays on the Node fallback.
 */
function isIssueWriteRequest(method: string, target: string): boolean {
  const path = target.split("?", 1)[0] ?? target;
  // ["", "api", "issues", <key?>, <action?>] for a rooted path.
  const segments = path.split("/");
  if (segments[0] !== "" || segments[1] !== "api" || segments[2] !== "issues") {
    return false;
  }
  const key = segments[3];
  if (segments.length === 3) {
    return method === "POST";
  }
  if (segments.length === 4) {
    return method === "PATCH" && key !== undefined && key !== "";
  }
  if (segments.length === 5) {
    return (
      method === "POST" &&
      key !== undefined &&
      key !== "" &&
      (segments[4] === "labels" || segments[4] === "unblock")
    );
  }
  return false;
}

/**
 * The B5 agent flow: POST on `/api/issues/<one segment>/transition`,
 * `comments`, `relations`, `block`, or `release`, DELETE on
 * `/api/issues/<one segment>/relations/<one segment>`, and POST on exactly
 * `/api/claims/next`. This is the exact segment mirror of the `@agent_flow`,
 * `@agent_flow_delete`, and `@claims` matchers in `deploy/routes.caddy`: a
 * deeper path, any other action (`labels` and `unblock` belong to the B4 issue
 * writes), and any other method under `/api/issues` stay with their earlier
 * owner, so deeper segments Node happens to ignore never reach Rust.
 */
function isAgentFlowRequest(method: string, target: string): boolean {
  const path = target.split("?", 1)[0] ?? target;
  // ["", "api", "issues"|"claims", <key?>, <action?>] for a rooted path.
  const segments = path.split("/");
  if (segments[0] !== "" || segments[1] !== "api") {
    return false;
  }
  if (segments.length === 4 && segments[2] === "claims") {
    return method === "POST" && segments[3] === "next";
  }
  if (segments[2] !== "issues") {
    return false;
  }
  const key = segments[3];
  if (key === undefined || key === "") {
    return false;
  }
  if (segments.length === 5) {
    return (
      method === "POST" &&
      (segments[4] === "transition" ||
        segments[4] === "comments" ||
        segments[4] === "relations" ||
        segments[4] === "block" ||
        segments[4] === "release")
    );
  }
  if (segments.length === 6) {
    return (
      method === "DELETE" &&
      segments[4] === "relations" &&
      segments[5] !== undefined &&
      segments[5] !== ""
    );
  }
  return false;
}

/**
 * A request owned by the native Rust service behind Caddy: a GET whose path is
 * in the read cluster (B1), POST/DELETE on exactly `/api/session` (B2), a
 * POST/PATCH/DELETE on exactly `/api/projects` or under `/api/projects/` (B3),
 * one of the four issue writes (B4), an agent-flow issue action or claim (B5),
 * a POST on exactly `/webhooks/github` (B7), or any request on `/api/passkeys`,
 * `/api/passkeys/...`, `/api/session/passkey`, or `/api/session/passkey/...`
 * (B10). Everything else in the frozen dialogue still goes to Node, including
 * non-POST methods on the webhook path and the trailing-slash
 * `/webhooks/github/` form, mirroring the POST-only `@webhook` matcher. Keep
 * this list in sync with the `@reads`, `@session`, `@writes`, `@issue_create`,
 * `@issue_patch`, `@issue_actions`, `@agent_flow`, `@agent_flow_delete`,
 * `@claims`, `@webhook`, `@passkeys`, and `@passkey_session` matchers in
 * `deploy/routes.caddy`. The Rust handler's own non-POST webhook contract is
 * covered by `crates/curved/tests/http_webhook.rs`, not this harness.
 */
function isRustRequest(method: string, target: string): boolean {
  const path = target.split("?", 1)[0] ?? target;
  // The B10 matchers are path-only, so every method on the passkey paths is
  // Rust-owned; the handlers themselves answer the method/segment 404s.
  if (
    path === "/api/passkeys" ||
    path.startsWith("/api/passkeys/") ||
    path === "/api/session/passkey" ||
    path.startsWith("/api/session/passkey/")
  ) {
    return true;
  }
  if (path === "/api/session") {
    return method === "POST" || method === "DELETE";
  }
  if (method === "GET") {
    return (
      path === "/api/me" ||
      path === "/api/ready" ||
      path === "/api/projects" ||
      path.startsWith("/api/projects/") ||
      path === "/api/issues" ||
      path.startsWith("/api/issues/")
    );
  }
  if (isIssueWriteRequest(method, target)) {
    return true;
  }
  if (isAgentFlowRequest(method, target)) {
    return true;
  }
  if (method === "POST" && path === "/webhooks/github") {
    return true;
  }
  return (
    (method === "POST" || method === "PATCH" || method === "DELETE") &&
    (path === "/api/projects" || path.startsWith("/api/projects/"))
  );
}

interface ScenarioOptions {
  /**
   * Routes all native slices (reads, session, project, issue writes, the agent
   * flow, the GitHub webhook POST deliveries, and the passkey routes) to Rust;
   * the non-POST webhook route-404 remains a Node request, as in deployment.
   */
  rustOwned: boolean;
}

/** Reads a project list body's keys for archived-inclusion assertions. */
function projectKeys(captured: CapturedResponse): string[] {
  const parsed = JSON.parse(captured.body) as ProjectListResponse;
  return parsed.projects.map((project) => project.key);
}

/**
 * One deterministic HTTP scenario against the real server and a parity
 * database. Every request's status, allowlisted headers, and normalized body
 * are recorded in order so the golden freezes the whole dialogue. In
 * mixed-owner mode the same dialogue runs with its GET read cluster, the
 * POST/DELETE `/api/session` ids, the project and feature write ids, the four
 * B4 issue write ids, the B5 agent-flow ids, and the B7 webhook ids served by
 * the Rust binary while both processes share one throwaway database, so the
 * writes that precede a read are visible to the native service.
 */
async function runHttpApiScenario(options: ScenarioOptions): Promise<void> {
  await withParityDatabase(async (database) => {
    await resetParityDatabase(database);

    const seedDb = createDatabase(database.url);
    const ports = createPorts(seedDb);
    let agentToken: string;
    try {
      await createProject(ports, { key: "TAC", name: "Tactics" });
      await createProject(ports, { key: "DEL", name: "Delete me" });
      const alice = await createAgent(ports, "alice");
      agentToken = alice.token;
      await createIssue(ports, {
        project: "TAC",
        title: "Blocked work",
        status: "todo",
        priority: 1,
      });
      await createIssue(ports, {
        project: "TAC",
        title: "Review work",
        status: "todo",
        priority: 2,
      });
      await createIssue(ports, {
        project: "TAC",
        title: "Release work",
        status: "todo",
        priority: 3,
      });
      // One current-domain credential backs the passkey list, the login
      // options allowlist, and the successful delete. Its public key is never
      // used: the dialogue covers deterministic flows only, no real ceremony.
      await ports.passkeys.create({
        id: "cred-1",
        publicKey: new Uint8Array([1, 2, 3]),
        counter: 0,
        transports: ["internal"],
        deviceType: "singleDevice",
        backedUp: false,
        nickname: "Phone",
        rpId: "localhost",
      });
    } finally {
      await seedDb.close();
    }

    const serverEnv = {
      DATABASE_URL: database.url,
      CURVED_UI_TOKEN: UI_TOKEN,
      GITHUB_WEBHOOK_SECRET: WEBHOOK_SECRET,
      COOKIE_SECURE: "false",
    };
    const server = await startServer({ env: serverEnv });

    let rustServer: ServerHandle | undefined;
    try {
      if (options.rustOwned) {
        rustServer = await startServer({
          env: serverEnv,
          command: rustServerCommand(),
        });
      }
      const steps: Step[] = [];
      let cookiePair = "";
      let rustRequests = 0;
      let issueWriteRequests = 0;
      let agentFlowRequests = 0;
      let webhookRequests = 0;
      let webhookNodeRequests = 0;
      let passkeyRequests = 0;

      function authHeaders(lane: AuthLane): Record<string, string> {
        switch (lane) {
          case "human-bearer":
            return { authorization: `Bearer ${UI_TOKEN}` };
          case "human-cookie":
            return { cookie: cookiePair };
          case "agent":
            return { authorization: `Bearer ${agentToken}` };
          case "none":
            return {};
        }
      }

      async function rawCall(
        id: string,
        method: string,
        path: string,
        lane: AuthLane,
        body: unknown,
        expectedStatus: number,
        expectedCode?: string,
      ): Promise<RawCall> {
        const headers = authHeaders(lane);
        let payload: string | undefined;
        if (body !== undefined) {
          headers["content-type"] = "application/json";
          payload = JSON.stringify(body);
        }
        const target =
          rustServer !== undefined && isRustRequest(method, path)
            ? rustServer
            : server;
        if (target === rustServer) {
          rustRequests += 1;
          if (ISSUE_WRITE_STEP.test(id)) {
            issueWriteRequests += 1;
          }
          if (AGENT_FLOW_STEP.test(id)) {
            agentFlowRequests += 1;
          }
          if (PASSKEY_STEP.test(id)) {
            passkeyRequests += 1;
          }
        }
        const response = await fetch(`${target.baseUrl}${path}`, {
          method,
          headers,
          body: payload,
        });
        assert.equal(
          response.status,
          expectedStatus,
          `${id}: expected status ${expectedStatus}`,
        );
        const setCookie = response.headers.get("set-cookie");
        const captured = await captureResponse(response);
        if (expectedCode !== undefined) {
          const parsed = JSON.parse(captured.body) as ErrorResponse;
          assert.equal(parsed.error.code, expectedCode, `${id}: error code`);
        }
        steps.push({ id, method, path, auth: lane, ...captured });
        return { captured, setCookie };
      }

      async function call(
        id: string,
        method: string,
        path: string,
        lane: AuthLane,
        body: unknown,
        expectedStatus: number,
        expectedCode?: string,
      ): Promise<CapturedResponse> {
        const { captured } = await rawCall(
          id,
          method,
          path,
          lane,
          body,
          expectedStatus,
          expectedCode,
        );
        return captured;
      }

      /**
       * Sends one GitHub webhook delivery with a raw body and an exact HMAC
       * signature, recording the exchange as a golden step. The signature is
       * computed over the literal body string, so a malformed-JSON step signs
       * the bytes it sends. Pass `signature: null` to omit the header entirely
       * and a string to send a deliberately wrong one.
       */
      async function webhookCall(
        id: string,
        event: string,
        rawBody: string,
        expectedStatus: number,
        options: {
          signature?: string | null;
          method?: string;
          expectedCode?: string;
        } = {},
      ): Promise<CapturedResponse> {
        const method = options.method ?? "POST";
        const path = "/webhooks/github";
        const headers: Record<string, string> = {
          "x-github-event": event,
        };
        if (method === "POST") {
          headers["content-type"] = "application/json";
        }
        if (options.signature !== null) {
          headers["x-hub-signature-256"] =
            options.signature ?? githubSignature(rawBody);
        }
        const target =
          rustServer !== undefined && isRustRequest(method, path)
            ? rustServer
            : server;
        if (WEBHOOK_STEP.test(id)) {
          if (target === rustServer) {
            webhookRequests += 1;
          } else {
            webhookNodeRequests += 1;
          }
        }
        if (target === rustServer) {
          rustRequests += 1;
        }
        const response = await fetch(`${target.baseUrl}${path}`, {
          method,
          headers,
          body: method === "POST" ? rawBody : undefined,
        });
        assert.equal(
          response.status,
          expectedStatus,
          `${id}: expected status ${expectedStatus}`,
        );
        const captured = await captureResponse(response);
        if (options.expectedCode !== undefined) {
          const parsed = JSON.parse(captured.body) as ErrorResponse;
          assert.equal(
            parsed.error.code,
            options.expectedCode,
            `${id}: error code`,
          );
        }
        steps.push({ id, method, path, auth: "none", ...captured });
        return captured;
      }

      /**
       * Sends one request to a specific server without recording a golden
       * step. Used for the direct Node-vs-Rust differential checks.
       */
      async function directCall(
        target: ServerHandle,
        method: string,
        path: string,
        lane: AuthLane,
        body?: unknown,
      ): Promise<CapturedResponse> {
        const headers = authHeaders(lane);
        let payload: string | undefined;
        if (body !== undefined) {
          headers["content-type"] = "application/json";
          payload = JSON.stringify(body);
        }
        const response = await fetch(`${target.baseUrl}${path}`, {
          method,
          headers,
          body: payload,
        });
        return captureResponse(response);
      }

      /** Runs one Node write through the real HTTP path with a status check. */
      async function nodeWrite(
        id: string,
        method: string,
        path: string,
        lane: AuthLane,
        body: unknown,
        expectedStatus: number,
      ): Promise<CapturedResponse> {
        const captured = await directCall(server, method, path, lane, body);
        assert.equal(
          captured.status,
          expectedStatus,
          `${id}: expected status ${expectedStatus}`,
        );
        return captured;
      }

      /**
       * Gets the same read from both servers and asserts normalized parity.
       * Status, allowlisted headers, and the normalized JSON body must match;
       * no golden file is consulted. Returns the Rust capture.
       */
      async function compareRead(
        id: string,
        path: string,
        lane: AuthLane,
      ): Promise<CapturedResponse> {
        const rust = rustServer;
        assert.ok(rust !== undefined, `${id}: the Rust server must be running`);
        const [nodeCaptured, rustCaptured] = await Promise.all([
          directCall(server, "GET", path, lane),
          directCall(rust, "GET", path, lane),
        ]);
        assert.equal(rustCaptured.status, nodeCaptured.status, `${id}: status`);
        assert.deepEqual(
          rustCaptured.headers,
          nodeCaptured.headers,
          `${id}: headers`,
        );
        const difference = diff(nodeCaptured.body, rustCaptured.body);
        assert.equal(difference, null, `${id}: body\n${difference}`);
        return rustCaptured;
      }

      // Identity: human bearer, agent bearer, unauthenticated.
      await call("me.human-bearer", "GET", "/api/me", "human-bearer", undefined, 200);
      await call("me.agent", "GET", "/api/me", "agent", undefined, 200);
      await call("me.unauthenticated", "GET", "/api/me", "none", undefined, 401, "not_authenticated");

      // Sign in to obtain the human session cookie used by cookie lanes. A
      // rejected token must not set a cookie.
      const rejected = await rawCall(
        "session.login.wrong-token",
        "POST",
        "/api/session",
        "none",
        { token: "wrong-token" },
        401,
        "not_authenticated",
      );
      assert.equal(
        rejected.setCookie,
        null,
        "a rejected login must not set a cookie",
      );
      const login = await rawCall(
        "session.login",
        "POST",
        "/api/session",
        "none",
        { token: UI_TOKEN },
        200,
      );
      assert.ok(login.setCookie !== null, "login must set a session cookie");
      cookiePair = login.setCookie.split(";")[0] ?? "";
      assert.match(cookiePair, /^curved_session=/);

      // Projects list: cookie, agent, includeArchived, unauthenticated.
      await call("projects.list.cookie", "GET", "/api/projects", "human-cookie", undefined, 200);
      await call("projects.list.agent", "GET", "/api/projects", "agent", undefined, 200);
      await call(
        "projects.list.include-archived",
        "GET",
        "/api/projects?includeArchived=true",
        "human-bearer",
        undefined,
        200,
      );
      await call(
        "projects.list.unauthenticated",
        "GET",
        "/api/projects",
        "none",
        undefined,
        401,
        "not_authenticated",
      );

      // Projects write lanes.
      await call(
        "projects.create.human",
        "POST",
        "/api/projects",
        "human-bearer",
        { key: "OPS", name: "Operations" },
        201,
      );
      await call(
        "projects.create.agent",
        "POST",
        "/api/projects",
        "agent",
        { key: "AGT", name: "Agent project" },
        403,
        "forbidden_transition",
      );
      await call(
        "projects.create.duplicate",
        "POST",
        "/api/projects",
        "human-bearer",
        { key: "TAC", name: "Tactics again" },
        409,
        "duplicate",
      );
      await call(
        "projects.create.missing-name",
        "POST",
        "/api/projects",
        "human-bearer",
        { key: "BAD" },
        400,
        "validation",
      );

      // Project detail and patch lanes.
      await call("projects.get.human", "GET", "/api/projects/TAC", "human-bearer", undefined, 200);
      await call("projects.get.unknown", "GET", "/api/projects/NOPE", "human-bearer", undefined, 404, "not_found");
      await call(
        "projects.patch.empty",
        "PATCH",
        "/api/projects/TAC",
        "human-bearer",
        {},
        400,
        "validation",
      );
      await call(
        "projects.patch.key",
        "PATCH",
        "/api/projects/TAC",
        "human-bearer",
        { key: "XX" },
        400,
        "validation",
      );
      const prioritySet = await call(
        "projects.patch.priority",
        "PATCH",
        "/api/projects/TAC",
        "human-bearer",
        { priority: 2 },
        200,
      );
      assert.equal(
        (JSON.parse(prioritySet.body) as ProjectResponse).project.priority,
        2,
        "an explicit priority must be stored",
      );
      const renamed = await call(
        "projects.patch.human",
        "PATCH",
        "/api/projects/TAC",
        "human-bearer",
        { name: "Tactics Updated" },
        200,
      );
      assert.equal(
        (JSON.parse(renamed.body) as ProjectResponse).project.priority,
        2,
        "an absent priority must stay unchanged",
      );
      const priorityCleared = await call(
        "projects.patch.priority-null",
        "PATCH",
        "/api/projects/TAC",
        "human-bearer",
        { priority: null },
        200,
      );
      assert.equal(
        (JSON.parse(priorityCleared.body) as ProjectResponse).project.priority,
        null,
        "an explicit null must clear the priority",
      );
      await call(
        "projects.patch.agent",
        "PATCH",
        "/api/projects/TAC",
        "agent",
        { name: "Agent edit" },
        403,
        "forbidden_transition",
      );

      // Project delete lanes.
      await call(
        "projects.delete.confirm-mismatch",
        "DELETE",
        "/api/projects/DEL",
        "human-bearer",
        { confirmKey: "NOPE" },
        400,
        "validation",
      );
      await call(
        "projects.delete.agent",
        "DELETE",
        "/api/projects/DEL",
        "agent",
        { confirmKey: "DEL" },
        403,
        "forbidden_transition",
      );
      await call(
        "projects.delete.human",
        "DELETE",
        "/api/projects/DEL",
        "human-bearer",
        { confirmKey: "DEL" },
        204,
      );
      await call(
        "projects.delete.again",
        "DELETE",
        "/api/projects/DEL",
        "human-bearer",
        { confirmKey: "DEL" },
        404,
        "not_found",
      );

      // Archive is the reversible stop; restore clears the archive stamp.
      const archived = await call(
        "projects.archive.human",
        "PATCH",
        "/api/projects/OPS",
        "human-bearer",
        { archived: true },
        200,
      );
      assert.notEqual(
        (JSON.parse(archived.body) as ProjectResponse).project.archivedAt,
        null,
        "archiving must stamp archivedAt",
      );
      const restored = await call(
        "projects.restore.human",
        "PATCH",
        "/api/projects/OPS",
        "human-bearer",
        { archived: false },
        200,
      );
      assert.equal(
        (JSON.parse(restored.body) as ProjectResponse).project.archivedAt,
        null,
        "restoring must clear archivedAt",
      );

      // Feature plan lanes.
      await call(
        "features.list.human",
        "GET",
        "/api/projects/TAC/features",
        "human-bearer",
        undefined,
        200,
      );
      const firstFeature = await call(
        "features.create.human",
        "POST",
        "/api/projects/TAC/features",
        "human-bearer",
        { title: "Plan the work", description: "First plan" },
        201,
      );
      const firstFeatureBody = JSON.parse(firstFeature.body) as FeatureResponse;
      assert.equal(firstFeatureBody.feature.number, 1, "the first feature is F1");
      assert.equal(
        firstFeatureBody.feature.status,
        "planned",
        "a new feature starts planned",
      );
      const secondFeature = await call(
        "features.create.second",
        "POST",
        "/api/projects/TAC/features",
        "human-bearer",
        { title: "Second plan" },
        201,
      );
      const secondFeatureBody = JSON.parse(secondFeature.body) as FeatureResponse;
      assert.equal(
        secondFeatureBody.feature.number,
        2,
        "TAC's second feature is F2",
      );
      assert.equal(
        secondFeatureBody.feature.status,
        "planned",
        "a new feature starts planned",
      );
      const otherProjectFeature = await call(
        "features.create.other-project",
        "POST",
        "/api/projects/OPS/features",
        "human-bearer",
        { title: "Ops plan" },
        201,
      );
      const otherProjectFeatureBody = JSON.parse(
        otherProjectFeature.body,
      ) as FeatureResponse;
      assert.equal(
        otherProjectFeatureBody.feature.number,
        1,
        "feature numbering restarts per project",
      );
      assert.equal(
        otherProjectFeatureBody.feature.status,
        "planned",
        "a new feature starts planned",
      );
      await call(
        "features.move.human",
        "PATCH",
        "/api/projects/TAC/features/1",
        "human-bearer",
        { status: "in_progress" },
        200,
      );
      await call(
        "features.move.back",
        "PATCH",
        "/api/projects/TAC/features/1",
        "human-bearer",
        { status: "planned" },
        200,
      );
      await call(
        "features.move.illegal",
        "PATCH",
        "/api/projects/TAC/features/1",
        "human-bearer",
        { status: "done" },
        409,
        "illegal_transition",
      );
      await call(
        "features.move.agent",
        "PATCH",
        "/api/projects/TAC/features/1",
        "agent",
        { status: "planned" },
        403,
        "forbidden_transition",
      );
      await call(
        "features.move.unknown",
        "PATCH",
        "/api/projects/TAC/features/99",
        "human-bearer",
        { status: "in_progress" },
        404,
        "not_found",
      );
      await call(
        "features.path.extra-segment",
        "PATCH",
        "/api/projects/TAC/features/1/preview",
        "human-bearer",
        { status: "in_progress" },
        404,
        "not_found",
      );
      await call(
        "features.path.non-numeric",
        "PATCH",
        "/api/projects/TAC/features/one",
        "human-bearer",
        { status: "in_progress" },
        404,
        "not_found",
      );
      await call(
        "features.path.zero",
        "PATCH",
        "/api/projects/TAC/features/0",
        "human-bearer",
        { status: "in_progress" },
        404,
        "not_found",
      );
      // `Number(segment)` is not a safe integer, so the use case rejects it
      // with the JavaScript number string in the message.
      await call(
        "features.move.number.unsafe",
        "PATCH",
        "/api/projects/TAC/features/99999999999999999999999",
        "human-bearer",
        { status: "in_progress" },
        400,
        "validation",
      );
      // A safe integer above int4 passes validation and overflows the column.
      await call(
        "features.move.number.overflow",
        "PATCH",
        "/api/projects/TAC/features/3000000000",
        "human-bearer",
        { status: "in_progress" },
        500,
        "internal",
      );

      // Issue creation and read/patch lanes.
      const firstIssue = await call(
        "issues.create.human",
        "POST",
        "/api/issues",
        "human-bearer",
        { project: "TAC", title: "First issue", description: "A first issue", priority: 2 },
        201,
      );
      assert.equal(
        (JSON.parse(firstIssue.body) as IssueResponse).issue.key,
        "TAC-4",
      );
      await call(
        "issues.create.agent",
        "POST",
        "/api/issues",
        "agent",
        { project: "TAC", title: "Agent issue" },
        201,
      );
      await call(
        "issues.create.spec-agent",
        "POST",
        "/api/issues",
        "agent",
        { project: "TAC", title: "Spec issue", spec: true },
        403,
        "forbidden_transition",
      );
      await call(
        "issues.create.missing-title",
        "POST",
        "/api/issues",
        "human-bearer",
        { project: "TAC" },
        400,
        "validation",
      );
      await call("issues.list.human", "GET", "/api/issues", "human-bearer", undefined, 200);
      await call(
        "issues.list.filter",
        "GET",
        "/api/issues?project=TAC",
        "human-bearer",
        undefined,
        200,
      );
      await call(
        "issues.list.malformed-project",
        "GET",
        "/api/issues?project=bad",
        "human-bearer",
        undefined,
        400,
        "validation",
      );
      await call(
        "issues.list.unknown-project",
        "GET",
        "/api/issues?project=ZZZ",
        "human-bearer",
        undefined,
        404,
        "not_found",
      );
      await call(
        "issues.get.padded",
        "GET",
        "/api/issues/TAC-0004",
        "human-bearer",
        undefined,
        200,
      );
      await call(
        "issues.get.unknown",
        "GET",
        "/api/issues/NOPE-1",
        "human-bearer",
        undefined,
        404,
        "not_found",
      );
      await call(
        "issues.patch.human",
        "PATCH",
        "/api/issues/TAC-4",
        "human-bearer",
        { title: "First issue updated" },
        200,
      );
      await call(
        "issues.patch.project",
        "PATCH",
        "/api/issues/TAC-4",
        "human-bearer",
        { project: "OPS" },
        400,
        "validation",
      );
      await call(
        "issues.patch.agent",
        "PATCH",
        "/api/issues/TAC-4",
        "agent",
        { title: "Agent edit" },
        403,
        "forbidden_transition",
      );

      // Labels.
      await call(
        "issues.labels.human",
        "POST",
        "/api/issues/TAC-4/labels",
        "human-bearer",
        { labels: ["bug", "ui"] },
        200,
      );
      await call(
        "issues.labels.agent",
        "POST",
        "/api/issues/TAC-4/labels",
        "agent",
        { labels: ["agent-label"] },
        403,
        "forbidden_transition",
      );

      // Comments.
      await call(
        "issues.comments.human",
        "POST",
        "/api/issues/TAC-4/comments",
        "human-bearer",
        { body: "Looks good to me" },
        201,
      );
      await call(
        "issues.comments.blank",
        "POST",
        "/api/issues/TAC-4/comments",
        "human-bearer",
        { body: "" },
        400,
        "validation",
      );

      // Relations: add, idempotent add, remove, idempotent remove, self-edge.
      await call(
        "issues.relations.add",
        "POST",
        "/api/issues/TAC-1/relations",
        "human-bearer",
        { blocking: "TAC-3" },
        200,
      );
      await call(
        "issues.relations.add-duplicate",
        "POST",
        "/api/issues/TAC-1/relations",
        "human-bearer",
        { blocking: "TAC-3" },
        200,
      );
      await call(
        "issues.relations.remove",
        "DELETE",
        "/api/issues/TAC-1/relations/TAC-3",
        "human-bearer",
        undefined,
        200,
      );
      await call(
        "issues.relations.remove-absent",
        "DELETE",
        "/api/issues/TAC-1/relations/TAC-3",
        "human-bearer",
        undefined,
        200,
      );
      await call(
        "issues.relations.self",
        "POST",
        "/api/issues/TAC-1/relations",
        "human-bearer",
        { blocking: "TAC-1" },
        400,
        "validation",
      );

      // Ready queue: human cookie, both with a project filter, agent.
      await call("ready.human-cookie", "GET", "/api/ready", "human-cookie", undefined, 200);
      await call(
        "ready.human-filter",
        "GET",
        "/api/ready?project=TAC",
        "human-cookie",
        undefined,
        200,
      );
      await call(
        "ready.agent",
        "GET",
        "/api/ready?project=TAC",
        "agent",
        undefined,
        200,
      );

      // Agent flow: claim, busy, block, review, release, no-ready, unblock.
      const claimed = await call(
        "claims.next.first",
        "POST",
        "/api/claims/next?project=TAC",
        "agent",
        undefined,
        201,
      );
      assert.equal(
        (JSON.parse(claimed.body) as IssueResponse).issue.key,
        "TAC-1",
      );
      await call(
        "claims.next.busy",
        "POST",
        "/api/claims/next?project=TAC",
        "agent",
        undefined,
        409,
        "agent_busy",
      );
      await call(
        "issues.block.human",
        "POST",
        "/api/issues/TAC-1/block",
        "human-bearer",
        { reason: "Waiting on upstream" },
        403,
        "forbidden_transition",
      );
      await call(
        "issues.block.agent",
        "POST",
        "/api/issues/TAC-1/block",
        "agent",
        { reason: "Waiting on upstream" },
        200,
      );
      const reviewed = await call(
        "claims.next.second",
        "POST",
        "/api/claims/next?project=TAC",
        "agent",
        undefined,
        201,
      );
      assert.equal(
        (JSON.parse(reviewed.body) as IssueResponse).issue.key,
        "TAC-2",
      );
      await call(
        "issues.transition.agent-review",
        "POST",
        "/api/issues/TAC-2/transition",
        "agent",
        { to: "in_review", body: "Ready for review" },
        200,
      );
      await call(
        "issues.transition.human-done",
        "POST",
        "/api/issues/TAC-2/transition",
        "human-bearer",
        { to: "done" },
        200,
      );
      const releasedIssue = await call(
        "claims.next.third",
        "POST",
        "/api/claims/next?project=TAC",
        "agent",
        undefined,
        201,
      );
      assert.equal(
        (JSON.parse(releasedIssue.body) as IssueResponse).issue.key,
        "TAC-3",
      );
      await call(
        "issues.release.human",
        "POST",
        "/api/issues/TAC-3/release",
        "human-bearer",
        undefined,
        403,
        "forbidden_transition",
      );
      await call(
        "issues.release.agent",
        "POST",
        "/api/issues/TAC-3/release",
        "agent",
        undefined,
        200,
      );
      await call(
        "claims.next.no-ready",
        "POST",
        "/api/claims/next?project=OPS",
        "agent",
        undefined,
        409,
        "no_ready_issue",
      );
      await call(
        "issues.unblock.agent",
        "POST",
        "/api/issues/TAC-1/unblock",
        "agent",
        undefined,
        403,
        "forbidden_transition",
      );
      await call(
        "issues.unblock.human",
        "POST",
        "/api/issues/TAC-1/unblock",
        "human-bearer",
        undefined,
        200,
      );

      // Generic status transition: legal, then an illegal edge.
      await call(
        "issues.transition.legal",
        "POST",
        "/api/issues/TAC-4/transition",
        "human-bearer",
        { to: "todo" },
        200,
      );
      await call(
        "issues.transition.illegal",
        "POST",
        "/api/issues/TAC-4/transition",
        "human-bearer",
        { to: "done" },
        409,
        "illegal_transition",
      );

      // GitHub webhook slice (B7): Node records these from its oracle. In the
      // mixed-owner replay the POST deliveries are Rust-owned while the final
      // non-POST route-404 stays on the Node fallback, mirroring the POST-only
      // `@webhook` matcher. The git actor may only move In Progress -> In
      // Review -> Done, so move TAC-4 to In Progress through the existing
      // transition route first. This setup is state, not a webhook exchange,
      // so it is not recorded: the golden gains only the `webhook.*` steps.
      const webhookSetup = await directCall(
        server,
        "POST",
        "/api/issues/TAC-4/transition",
        "human-bearer",
        { to: "in_progress" },
      );
      assert.equal(
        webhookSetup.status,
        200,
        "webhook setup: TAC-4 must move to In Progress",
      );

      const openedBody = JSON.stringify({
        action: "opened",
        number: 46,
        pull_request: {
          action: "opened",
          draft: false,
          merged: false,
          head: { ref: "feature/TAC-4" },
          title: "TAC-4 wire the webhook",
        },
      });
      const closedBody = JSON.stringify({
        action: "closed",
        number: 46,
        pull_request: {
          action: "closed",
          draft: false,
          merged: true,
          head: { ref: "feature/TAC-4" },
          title: "TAC-4 wire the webhook",
        },
      });

      // Unsigned and wrong-signature deliveries are rejected before parsing.
      await webhookCall("webhook.unsigned", "pull_request", openedBody, 401, {
        signature: null,
        expectedCode: "not_authenticated",
      });
      await webhookCall("webhook.wrong-signature", "pull_request", openedBody, 401, {
        signature: `sha256=${"0".repeat(64)}`,
        expectedCode: "not_authenticated",
      });

      // A correctly signed body that is not JSON is a validation failure.
      await webhookCall("webhook.malformed-json", "pull_request", '{"action":', 400, {
        expectedCode: "validation",
      });

      // Non-pull_request events and draft pull requests are ignored.
      await webhookCall(
        "webhook.push-ignored",
        "push",
        JSON.stringify({ ref: "refs/heads/main" }),
        200,
      );
      await webhookCall(
        "webhook.opened-draft-ignored",
        "pull_request",
        JSON.stringify({
          action: "opened",
          number: 46,
          pull_request: {
            action: "opened",
            draft: true,
            merged: false,
            head: { ref: "feature/TAC-4" },
            title: "TAC-4 wire the webhook",
          },
        }),
        200,
      );

      // Opened non-draft moves In Progress -> In Review as the git actor.
      await webhookCall("webhook.opened", "pull_request", openedBody, 200);
      const openedView = await call(
        "webhook.opened.view",
        "GET",
        "/api/issues/TAC-4",
        "human-bearer",
        undefined,
        200,
      );
      const openedTimeline = JSON.parse(openedView.body) as IssueTimelineResponse;
      assert.equal(openedTimeline.issue.status, "in_review");
      const openedEvent = openedTimeline.events.at(-1);
      assert.equal(openedEvent?.actorType, "git");
      assert.equal(openedEvent?.toStatus, "in_review");
      assert.equal(openedEvent?.body, "pull request #46 opened");

      // A replay is ignored: still In Review with no additional event.
      await webhookCall("webhook.replay", "pull_request", openedBody, 200);
      const replayView = await call(
        "webhook.replay.view",
        "GET",
        "/api/issues/TAC-4",
        "human-bearer",
        undefined,
        200,
      );
      const replayTimeline = JSON.parse(replayView.body) as IssueTimelineResponse;
      assert.equal(replayTimeline.issue.status, "in_review");
      assert.deepEqual(replayTimeline.events, openedTimeline.events);

      // Closed merged moves In Review -> Done as the git actor.
      await webhookCall("webhook.closed-merged", "pull_request", closedBody, 200);
      const closedView = await call(
        "webhook.closed.view",
        "GET",
        "/api/issues/TAC-4",
        "human-bearer",
        undefined,
        200,
      );
      const closedTimeline = JSON.parse(closedView.body) as IssueTimelineResponse;
      assert.equal(closedTimeline.issue.status, "done");
      assert.equal(closedTimeline.events.length, openedTimeline.events.length + 1);
      const closedEvent = closedTimeline.events.at(-1);
      assert.equal(closedEvent?.actorType, "git");
      assert.equal(closedEvent?.toStatus, "done");
      assert.equal(closedEvent?.body, "pull request #46 closed");

      // Non-POST on the exact path is the route-not-found body, not the SPA.
      await webhookCall("webhook.route-not-found", "push", "", 404, {
        method: "GET",
        expectedCode: "not_found",
      });

      if (options.rustOwned) {
        // Direct Node-vs-Rust differential reads for cases the frozen golden
        // does not cover. These never append steps and never touch a golden.
        await compareRead(
          "reads.passkeys.available",
          "/api/passkeys/available",
          "none",
        );
        await compareRead(
          "reads.issues.status-todo",
          "/api/issues?status=todo",
          "human-bearer",
        );
        await compareRead(
          "reads.features.status-planned",
          "/api/projects/TAC/features?status=planned",
          "human-bearer",
        );
        // TAC-4 carries the dialogue's labels and comment; TAC-1 carries its
        // relation add and remove events.
        await compareRead(
          "reads.issues.detail-after-labels-comments",
          "/api/issues/TAC-4",
          "human-bearer",
        );
        await compareRead(
          "reads.issues.detail-after-relations",
          "/api/issues/TAC-1",
          "human-bearer",
        );

        // Archived-project inclusion: create and archive a throwaway project
        // through Node's write route, then read both servers.
        await nodeWrite(
          "reads.projects.archive.create",
          "POST",
          "/api/projects",
          "human-bearer",
          { key: "ARC", name: "Archive me" },
          201,
        );
        await nodeWrite(
          "reads.projects.archive.archive",
          "PATCH",
          "/api/projects/ARC",
          "human-bearer",
          { archived: true },
          200,
        );
        const archivedView = await compareRead(
          "reads.projects.include-archived",
          "/api/projects?includeArchived=true",
          "human-bearer",
        );
        const defaultView = await compareRead(
          "reads.projects.default-after-archive",
          "/api/projects",
          "human-bearer",
        );
        assert.ok(
          projectKeys(archivedView).includes("ARC"),
          "includeArchived=true must list the archived project",
        );
        assert.ok(
          !projectKeys(defaultView).includes("ARC"),
          "the default project list must omit the archived project",
        );
      }

      // Passkey slice (B10). The seeded credential is current-domain, so the
      // availability flag is true, login options allowlist it, and the
      // successful delete below removes it. The deterministic rejection lanes
      // (no real WebAuthn ceremony) are the byte shapes both owners must
      // reproduce; the final options call proves the domain filter.
      const availability = await call(
        "passkeys.available.public",
        "GET",
        "/api/passkeys/available",
        "none",
        undefined,
        200,
      );
      assert.equal(
        availability.headers["cache-control"],
        "no-store",
        "availability must not be cached",
      );
      const listedPasskeys = await call(
        "passkeys.list.human",
        "GET",
        "/api/passkeys",
        "human-bearer",
        undefined,
        200,
      );
      const listedPasskeyBody = JSON.parse(
        listedPasskeys.body,
      ) as PasskeyListResponse;
      assert.deepEqual(
        listedPasskeyBody.passkeys.map((passkey) => passkey.id),
        ["cred-1"],
        "the seeded credential must be listed",
      );
      assert.equal(
        listedPasskeyBody.passkeys[0]?.usable,
        true,
        "a current-domain credential must be usable",
      );
      await call(
        "passkeys.list.agent",
        "GET",
        "/api/passkeys",
        "agent",
        undefined,
        403,
        "forbidden_transition",
      );
      await call(
        "passkeys.list.unauth",
        "GET",
        "/api/passkeys",
        "none",
        undefined,
        401,
        "not_authenticated",
      );
      const registrationOptions = await call(
        "passkeys.options.human",
        "POST",
        "/api/passkeys/options",
        "human-bearer",
        undefined,
        200,
      );
      assert.equal(
        typeof (JSON.parse(registrationOptions.body) as PasskeyOptionsResponse)
          .challengeId,
        "string",
        "registration options must carry a challenge id",
      );
      await call(
        "passkeys.options.agent",
        "POST",
        "/api/passkeys/options",
        "agent",
        undefined,
        403,
        "forbidden_transition",
      );
      await call(
        "passkeys.register.invalid-challenge",
        "POST",
        "/api/passkeys",
        "human-bearer",
        { challengeId: "unknown-challenge", response: {} },
        400,
        "validation",
      );
      await call(
        "passkeys.register.agent",
        "POST",
        "/api/passkeys",
        "agent",
        { challengeId: "unknown-challenge", response: {} },
        403,
        "forbidden_transition",
      );
      const loginOptions = await call(
        "passkeys.login-options.available",
        "POST",
        "/api/session/passkey/options",
        "none",
        undefined,
        200,
      );
      const loginOptionsBody = JSON.parse(
        loginOptions.body,
      ) as PasskeyOptionsResponse;
      assert.equal(
        typeof loginOptionsBody.challengeId,
        "string",
        "login options must carry a challenge id",
      );
      await call(
        "passkeys.login.bad-assertion",
        "POST",
        "/api/session/passkey",
        "none",
        { challengeId: loginOptionsBody.challengeId, response: { id: "cred-1" } },
        401,
        "not_authenticated",
      );
      await call(
        "passkeys.login.missing-challenge-id",
        "POST",
        "/api/session/passkey",
        "none",
        { response: {} },
        400,
        "validation",
      );
      await call(
        "passkeys.login.unknown-challenge",
        "POST",
        "/api/session/passkey",
        "none",
        { challengeId: "unknown-challenge", response: { id: "cred-1" } },
        401,
        "not_authenticated",
      );
      await call(
        "passkeys.delete.success",
        "DELETE",
        "/api/passkeys/cred-1",
        "human-bearer",
        undefined,
        204,
      );
      await call(
        "passkeys.delete.unknown",
        "DELETE",
        "/api/passkeys/cred-missing",
        "human-bearer",
        undefined,
        404,
        "not_found",
      );
      await call(
        "passkeys.delete.agent",
        "DELETE",
        "/api/passkeys/cred-1",
        "agent",
        undefined,
        403,
        "forbidden_transition",
      );
      await call(
        "passkeys.login-options.no-passkey",
        "POST",
        "/api/session/passkey/options",
        "none",
        undefined,
        400,
        "validation",
      );

      // Session teardown: logout clears the cookie and revokes the row, so the
      // same cookie is rejected afterwards.
      const logout = await rawCall(
        "session.delete",
        "DELETE",
        "/api/session",
        "human-cookie",
        undefined,
        204,
      );
      assert.equal(
        logout.setCookie,
        "curved_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0",
        "logout must clear the session cookie",
      );
      await call(
        "session.delete.revoked-cookie",
        "GET",
        "/api/me",
        "human-cookie",
        undefined,
        401,
        "not_authenticated",
      );

      if (options.rustOwned) {
        assert.ok(
          rustRequests > 0,
          "the replay must send at least one request to the Rust server",
        );
        const issueWriteSteps = steps.filter((step) =>
          ISSUE_WRITE_STEP.test(step.id),
        );
        assert.ok(
          issueWriteSteps.length > 0,
          "the dialogue must record at least one issue write",
        );
        assert.equal(
          issueWriteRequests,
          issueWriteSteps.length,
          "every B4 issue write in the dialogue must be served by Rust",
        );
        const agentFlowSteps = steps.filter((step) =>
          AGENT_FLOW_STEP.test(step.id),
        );
        assert.ok(
          agentFlowSteps.length > 0,
          "the dialogue must record at least one agent-flow request",
        );
        assert.equal(
          agentFlowRequests,
          agentFlowSteps.length,
          "every B5 agent-flow request in the dialogue must be served by Rust",
        );
        const webhookSteps = steps.filter((step) =>
          WEBHOOK_STEP.test(step.id),
        );
        const webhookPostSteps = webhookSteps.filter(
          (step) => step.method === "POST" && step.path === "/webhooks/github",
        );
        assert.ok(
          webhookPostSteps.length > 0,
          "the dialogue must record at least one webhook POST",
        );
        assert.equal(
          webhookRequests,
          webhookPostSteps.length,
          "every B7 webhook POST in the dialogue must be served by Rust",
        );
        assert.equal(
          webhookNodeRequests,
          webhookSteps.filter(
            (step) => step.method !== "POST" && step.path === "/webhooks/github",
          ).length,
          "the non-POST webhook route 404 must stay on the Node fallback",
        );
        const passkeySteps = steps.filter((step) =>
          PASSKEY_STEP.test(step.id),
        );
        assert.ok(
          passkeySteps.length > 0,
          "the dialogue must record at least one passkey request",
        );
        assert.equal(
          passkeyRequests,
          passkeySteps.length,
          "every B10 passkey request in the dialogue must be served by Rust",
        );
      }
      await checkJsonGolden("http-api.json", { requests: steps });
    } finally {
      await rustServer?.close();
      await server.close();
    }
  }, { label: options.rustOwned ? "http_api_mixed_owner" : "http_api" });
}

test("http api parity scenario", async () => {
  await runHttpApiScenario({ rustOwned: false });
});

test(
  "http api mixed-owner parity",
  {
    skip: PARITY_UPDATE
      ? "the golden is recorded from the Node oracle only"
      : false,
  },
  async () => {
    await runHttpApiScenario({ rustOwned: true });
  },
);
