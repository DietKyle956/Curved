import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { test } from "node:test";
import { startServer } from "./lib/command.ts";
import {
  resetParityDatabase,
  withParityDatabase,
} from "./lib/db.ts";
import { checkJsonGolden } from "./lib/golden.ts";
import {
  captureResponse,
  type CapturedResponse,
} from "./lib/normalize.ts";
import {
  seedAgent,
  seedIssue,
  seedPasskey,
  seedProject,
  withSeed,
} from "./lib/seed.ts";

const UI_TOKEN = "parity-ui-token";
const WEBHOOK_SECRET = "parity-webhook-secret";

/** The exact signature header value the server verifies. */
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
 * One deterministic HTTP scenario against the Rust server and a parity
 * database. Every request's status, allowlisted headers, and normalized body
 * are recorded in order so the golden freezes the whole dialogue.
 */
async function runHttpApiScenario(): Promise<void> {
  await withParityDatabase(async (database) => {
    await resetParityDatabase(database);

    const agentToken = await withSeed(database, async (client) => {
      await seedProject(client, "TAC", "Tactics");
      await seedProject(client, "DEL", "Delete me");
      const alice = await seedAgent(client, "alice");
      await seedIssue(client, {
        project: "TAC",
        title: "Blocked work",
        status: "todo",
        priority: 1,
      });
      await seedIssue(client, {
        project: "TAC",
        title: "Review work",
        status: "todo",
        priority: 2,
      });
      await seedIssue(client, {
        project: "TAC",
        title: "Release work",
        status: "todo",
        priority: 3,
      });
      // One current-domain credential backs the passkey list, the login
      // options allowlist, and the successful delete. Its public key is never
      // used: the dialogue covers deterministic flows only, no real ceremony.
      await seedPasskey(client, {
        id: "cred-1",
        publicKey: [1, 2, 3],
        transports: ["internal"],
        deviceType: "singleDevice",
        backedUp: false,
        nickname: "Phone",
        rpId: "localhost",
      });
      return alice.token;
    });

    const serverEnv = {
      DATABASE_URL: database.url,
      CURVED_UI_TOKEN: UI_TOKEN,
      GITHUB_WEBHOOK_SECRET: WEBHOOK_SECRET,
      COOKIE_SECURE: "false",
    };
    const server = await startServer({ env: serverEnv });

    try {
      const steps: Step[] = [];
      let cookiePair = "";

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
        const response = await fetch(`${server.baseUrl}${path}`, {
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
        steps.push({
          id,
          method,
          path,
          auth: lane,
          status: captured.status,
          headers: captured.headers,
          body: captured.body,
        });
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
        const response = await fetch(`${server.baseUrl}${path}`, {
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
        steps.push({
          id,
          method,
          path,
          auth: "none",
          status: captured.status,
          headers: captured.headers,
          body: captured.body,
        });
        return captured;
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
      await call(
        "issues.patch.parent-set",
        "PATCH",
        "/api/issues/TAC-4",
        "human-bearer",
        { parent: "TAC-1" },
        200,
      );
      await call(
        "issues.patch.parent-cycle",
        "PATCH",
        "/api/issues/TAC-1",
        "human-bearer",
        { parent: "TAC-4" },
        400,
        "validation",
      );
      await call(
        "issues.patch.parent-self",
        "PATCH",
        "/api/issues/TAC-4",
        "human-bearer",
        { parent: "TAC-4" },
        400,
        "validation",
      );
      await call(
        "issues.patch.parent-clear",
        "PATCH",
        "/api/issues/TAC-4",
        "human-bearer",
        { parent: null },
        200,
      );
      const sealedSpec = await call(
        "issues.parent-spec.create",
        "POST",
        "/api/issues",
        "human-bearer",
        { project: "TAC", title: "Sealed parent spec", spec: true },
        201,
      );
      assert.equal(
        (JSON.parse(sealedSpec.body) as IssueResponse).issue.key,
        "TAC-6",
      );
      await call(
        "issues.parent-spec.start",
        "POST",
        "/api/issues/TAC-6/transition",
        "human-bearer",
        { to: "in_progress" },
        200,
      );
      await call(
        "issues.parent-spec.done",
        "POST",
        "/api/issues/TAC-6/transition",
        "human-bearer",
        { to: "done" },
        200,
      );
      await call(
        "issues.patch.parent-sealed",
        "PATCH",
        "/api/issues/TAC-4",
        "human-bearer",
        { parent: "TAC-6" },
        400,
        "validation",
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

      // GitHub webhook slice (B7): every delivery goes to the Rust server.
      // The git actor may only move In Progress -> In Review -> Done, so move
      // TAC-4 to In Progress through the existing
      // transition route first. This setup is state, not a webhook exchange,
      // so it is not recorded: the golden gains only the `webhook.*` steps.
      const webhookSetup = await fetch(
        `${server.baseUrl}/api/issues/TAC-4/transition`,
        {
          method: "POST",
          headers: {
            authorization: `Bearer ${UI_TOKEN}`,
            "content-type": "application/json",
          },
          body: JSON.stringify({ to: "in_progress" }),
        },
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

      await checkJsonGolden("http-api.json", { requests: steps });
    } finally {
      await server.close();
    }
  }, { label: "http_api" });
}

test("http api parity scenario", async () => {
  await runHttpApiScenario();
});
