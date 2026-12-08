import assert from "node:assert/strict";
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
  type CapturedResponse,
} from "./lib/normalize.ts";

const UI_TOKEN = "parity-ui-token";
const WEBHOOK_SECRET = "parity-webhook-secret";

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

interface RawCall {
  captured: CapturedResponse;
  setCookie: string | null;
}

/**
 * A read-cluster request: a GET whose path is owned by the native Rust service
 * in the B1 slice. Everything else in the frozen dialogue still goes to Node.
 */
function isReadRequest(method: string, target: string): boolean {
  if (method !== "GET") {
    return false;
  }
  const path = target.split("?", 1)[0] ?? target;
  return (
    path === "/api/me" ||
    path === "/api/ready" ||
    path === "/api/passkeys/available" ||
    path === "/api/projects" ||
    path.startsWith("/api/projects/") ||
    path === "/api/issues" ||
    path.startsWith("/api/issues/")
  );
}

interface ScenarioOptions {
  /** Routes the read cluster to the Rust server; writes stay on Node. */
  rustReads: boolean;
}

/**
 * One deterministic HTTP scenario against the real server and a parity
 * database. Every request's status, allowlisted headers, and normalized body
 * are recorded in order so the golden freezes the whole dialogue. In
 * read-slice mode the same dialogue runs with its GET read cluster served by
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
      if (options.rustReads) {
        rustServer = await startServer({
          env: serverEnv,
          command: rustServerCommand(),
        });
      }
      const steps: Step[] = [];
      let cookiePair = "";
      let rustRequests = 0;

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
          rustServer !== undefined && isReadRequest(method, path)
            ? rustServer
            : server;
        if (target === rustServer) {
          rustRequests += 1;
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

      // Identity: human bearer, agent bearer, unauthenticated.
      await call("me.human-bearer", "GET", "/api/me", "human-bearer", undefined, 200);
      await call("me.agent", "GET", "/api/me", "agent", undefined, 200);
      await call("me.unauthenticated", "GET", "/api/me", "none", undefined, 401, "not_authenticated");

      // Sign in to obtain the human session cookie used by cookie lanes.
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
      await call(
        "projects.patch.human",
        "PATCH",
        "/api/projects/TAC",
        "human-bearer",
        { name: "Tactics Updated" },
        200,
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

      // Feature plan lanes.
      await call(
        "features.list.human",
        "GET",
        "/api/projects/TAC/features",
        "human-bearer",
        undefined,
        200,
      );
      await call(
        "features.create.human",
        "POST",
        "/api/projects/TAC/features",
        "human-bearer",
        { title: "Plan the work", description: "First plan" },
        201,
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

      if (options.rustReads) {
        assert.ok(
          rustRequests > 0,
          "read slice replay must send at least one request to the Rust server",
        );
      }
      await checkJsonGolden("http-api.json", { requests: steps });
    } finally {
      await rustServer?.close();
      await server.close();
    }
  }, { label: options.rustReads ? "http_api_reads" : "http_api" });
}

test("http api parity scenario", async () => {
  await runHttpApiScenario({ rustReads: false });
});

test(
  "http api read slice parity",
  {
    skip: PARITY_UPDATE
      ? "the golden is recorded from the Node oracle only"
      : false,
  },
  async () => {
    await runHttpApiScenario({ rustReads: true });
  },
);
