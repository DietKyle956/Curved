import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { startServer, type ServerHandle } from "./lib/command.ts";
import { resetParityDatabase, withParityDatabase } from "./lib/db.ts";
import { checkJsonGolden } from "./lib/golden.ts";
import {
  captureResponse,
  normalizeHeaders,
  type CapturedResponse,
  type NormalizedHeaders,
} from "./lib/normalize.ts";
import {
  issueStatus,
  seedAgent,
  seedIssue,
  seedPasskey,
  seedProject,
  withSeed,
} from "./lib/seed.ts";

const UI_TOKEN = "parity-ui-token";
const WEBHOOK_SECRET = "parity-webhook-secret";
const JSON_HEADERS = { "content-type": "application/json" };
const HUMAN_BEARER = { authorization: `Bearer ${UI_TOKEN}` };

interface EdgeCase {
  id: string;
  description: string;
  status: number;
  headers: NormalizedHeaders;
  body: string;
}

interface CapturedCase {
  entry: EdgeCase;
  captured: CapturedResponse;
  setCookie: string | null;
}

/**
 * Sends one request to the running Rust server and captures its status,
 * allowlisted headers, and normalized body. HEAD bodies stay empty.
 */
async function captureCase(
  server: ServerHandle,
  id: string,
  description: string,
  path: string,
  init?: RequestInit,
): Promise<CapturedCase> {
  const response = await fetch(new URL(path, server.baseUrl), init);
  const setCookie = response.headers.get("set-cookie");
  let captured: CapturedResponse;
  try {
    captured = await captureResponse(response);
  } catch (error) {
    throw new Error(
      `${id} ${init?.method ?? "GET"} ${path}: ${(error as Error).message}`,
    );
  }
  const isHead = (init?.method ?? "GET") === "HEAD";
  return {
    entry: {
      id,
      description,
      status: captured.status,
      headers: captured.headers,
      body: isHead ? "" : captured.body,
    },
    captured,
    setCookie,
  };
}

async function captureEntry(
  server: ServerHandle,
  id: string,
  description: string,
  path: string,
  init?: RequestInit,
): Promise<EdgeCase> {
  return (await captureCase(server, id, description, path, init)).entry;
}

/**
 * One static SPA request, replayed against the Rust server built with the
 * fixture dist and once with a missing dist.
 */
interface StaticCase {
  id: string;
  description: string;
  path: string;
  init?: RequestInit;
}

/** The static SPA golden cases in capture order. */
const STATIC_REQUESTS: readonly StaticCase[] = [
  {
    id: "static.index",
    description: "GET / serves index.html with no-cache",
    path: "/",
  },
  {
    id: "static.head-index",
    description: "HEAD / serves the index headers without a body",
    path: "/",
    init: { method: "HEAD" },
  },
  {
    id: "static.asset",
    description: "GET /assets/app-abc123.js serves the immutable asset",
    path: "/assets/app-abc123.js",
  },
  {
    id: "static.missing-asset-fallback",
    description: "GET a missing asset falls back to index.html",
    path: "/assets/missing.js",
  },
  {
    id: "static.client-route",
    description: "GET a client route falls back to index.html",
    path: "/projects/TAC",
  },
  {
    id: "static.apix-route",
    description: "GET /apiX is not the API prefix and falls back to index.html",
    path: "/apiX",
  },
  {
    id: "static.traversal-dotdot",
    description: "GET an encoded dot-dot traversal returns plain-text 404",
    path: "/%2e%2e%2fpackage.json",
  },
  {
    id: "static.traversal-null",
    description: "GET a path containing an encoded NUL returns plain-text 404",
    path: "/assets/app%00.js",
  },
  {
    id: "static.traversal-backslash",
    description: "GET a path containing an encoded backslash returns plain-text 404",
    path: "/assets/app%5C.js",
  },
  {
    id: "static.non-get",
    description: "POST / returns the JSON route not found body",
    path: "/",
    init: { method: "POST" },
  },
];

const MISSING_DIST_CASE: StaticCase = {
  id: "static.missing-dist",
  description: "GET / with no built dist returns 503 text with no-store",
  path: "/",
};

/** Creates the fixture dist the rust server serves. */
async function createStaticFixture(): Promise<string> {
  const dist = await mkdtemp(join(tmpdir(), "curved-parity-http-edge-"));
  await mkdir(join(dist, "assets"));
  await writeFile(
    join(dist, "index.html"),
    "<!doctype html><html><body>curved parity shell</body></html>",
  );
  await writeFile(
    join(dist, "assets", "app-abc123.js"),
    "console.log('parity');",
  );
  return dist;
}

/** Sends one static request to the running server and captures it. */
async function captureStaticFromServer(
  server: ServerHandle,
  spec: StaticCase,
): Promise<EdgeCase> {
  return captureEntry(server, spec.id, spec.description, spec.path, spec.init);
}

/** The cache split and body rules the static golden freezes. */
function assertStaticInvariants(entries: EdgeCase[]): void {
  const byId = new Map(entries.map((entry) => [entry.id, entry]));

  const index = byId.get("static.index");
  assert.ok(index, "static.index missing");
  assert.equal(index.status, 200);
  assert.equal(index.headers["cache-control"], "no-cache");

  const head = byId.get("static.head-index");
  assert.ok(head, "static.head-index missing");
  assert.equal(head.status, 200);
  assert.equal(head.headers["cache-control"], "no-cache");
  assert.equal(head.body, "");

  const asset = byId.get("static.asset");
  assert.ok(asset, "static.asset missing");
  assert.equal(asset.status, 200);
  assert.equal(
    asset.headers["cache-control"],
    "public, max-age=31536000, immutable",
  );

  for (const id of [
    "static.missing-asset-fallback",
    "static.client-route",
    "static.apix-route",
  ]) {
    const entry = byId.get(id);
    assert.ok(entry, `${id} missing`);
    assert.equal(entry.status, 200);
    assert.equal(entry.headers["cache-control"], "no-cache");
  }

  for (const id of [
    "static.traversal-dotdot",
    "static.traversal-null",
    "static.traversal-backslash",
  ]) {
    const entry = byId.get(id);
    assert.ok(entry, `${id} missing`);
    assert.equal(entry.status, 404);
    assert.equal(entry.headers["content-type"], "text/plain; charset=utf-8");
  }

  const nonGet = byId.get("static.non-get");
  assert.ok(nonGet, "static.non-get missing");
  assert.equal(nonGet.status, 404);
  assert.equal(
    nonGet.headers["content-type"],
    "application/json; charset=utf-8",
  );
}

async function signIn(server: ServerHandle): Promise<string> {
  const response = await fetch(`${server.baseUrl}/api/session`, {
    method: "POST",
    headers: JSON_HEADERS,
    body: JSON.stringify({ token: UI_TOKEN }),
  });
  const setCookie = response.headers.get("set-cookie");
  assert.ok(setCookie, "sign-in did not set a cookie");
  const pair = setCookie.split(";")[0];
  assert.ok(pair, "sign-in cookie pair is empty");
  await response.text();
  return pair;
}

function sign(secret: string, rawBody: string): string {
  return `sha256=${createHmac("sha256", secret).update(rawBody, "utf8").digest("hex")}`;
}

async function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  const timeout = Promise.withResolvers<never>();
  const handle = setTimeout(() => {
    timeout.reject(new Error("timed out waiting for an SSE frame"));
  }, ms);
  try {
    return await Promise.race([promise, timeout.promise]);
  } finally {
    clearTimeout(handle);
  }
}

/** Splits a streaming body into exact `event: ...\ndata: ...\n\n` frames. */
class FrameReader {
  readonly #reader: ReadableStreamDefaultReader<Uint8Array>;
  readonly #decoder = new TextDecoder();
  #buffer = "";

  constructor(body: ReadableStream<Uint8Array>) {
    this.#reader = body.getReader();
  }

  async nextFrame(timeoutMs = 5000): Promise<string> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const boundary = this.#buffer.indexOf("\n\n");
      if (boundary !== -1) {
        const frame = this.#buffer.slice(0, boundary + 2);
        this.#buffer = this.#buffer.slice(boundary + 2);
        return frame;
      }
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new Error("timed out waiting for an SSE frame");
      }
      const chunk = await withTimeout(this.#reader.read(), remaining);
      if (chunk.done) {
        throw new Error("SSE stream ended before the expected frame");
      }
      this.#buffer += this.#decoder.decode(chunk.value, { stream: true });
    }
  }

  async cancel(): Promise<void> {
    try {
      await this.#reader.cancel();
    } catch {
      // The stream may already be closed by an abort.
    }
  }
}

function pullRequestPayload(
  action: "opened" | "closed",
  merged: boolean,
): Record<string, unknown> {
  return {
    action,
    number: 7,
    pull_request: {
      number: 7,
      title: "TAC-1 support",
      merged,
      head: { ref: "TAC-1-support" },
    },
  };
}

test("http edge golden", async () => {
  const dist = await createStaticFixture();

  try {
    await withParityDatabase(
      async (database) => {
        const serverEnv = {
          DATABASE_URL: database.url,
          CURVED_UI_TOKEN: UI_TOKEN,
          GITHUB_WEBHOOK_SECRET: WEBHOOK_SECRET,
          COOKIE_SECURE: "false",
          CURVED_WEB_DIST: dist,
        };
        const server = await startServer({ env: serverEnv });
        const blankSecretServer = await startServer({
          env: { ...serverEnv, GITHUB_WEBHOOK_SECRET: "" },
        });
        const missingDistServer = await startServer({
          env: {
            ...serverEnv,
            CURVED_WEB_DIST: join(dist, "missing-dist"),
          },
        });

        try {
          const cases: EdgeCase[] = [];

          // Sessions: the cookie attributes are the contract; only the nonce
          // is normalized.
          await resetParityDatabase(database);
          const created = await captureCase(
            server,
            "session.create.success",
            "POST /api/session with the UI token returns 200 and the session cookie",
            "/api/session",
            {
              method: "POST",
              headers: JSON_HEADERS,
              body: JSON.stringify({ token: UI_TOKEN }),
            },
          );
          cases.push(created.entry);
          assert.ok(created.setCookie, "session creation did not set a cookie");
          const cookie = created.setCookie.split(";")[0];
          assert.ok(cookie, "session cookie pair is empty");

          cases.push(
            await captureEntry(
              server,
              "session.create.wrong-token",
              "POST /api/session with a wrong token returns 401",
              "/api/session",
              {
                method: "POST",
                headers: JSON_HEADERS,
                body: JSON.stringify({ token: "wrong-token" }),
              },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "session.create.wrong-content-type",
              "POST /api/session with a non-JSON content type returns 400",
              "/api/session",
              {
                method: "POST",
                headers: { "content-type": "text/plain" },
                body: JSON.stringify({ token: UI_TOKEN }),
              },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "session.delete.cookie",
              "DELETE /api/session with a session cookie returns 204 and clears the cookie",
              "/api/session",
              { method: "DELETE", headers: { cookie } },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "session.delete.revoked-cookie",
              "DELETE /api/session with the revoked cookie returns 401",
              "/api/session",
              { method: "DELETE", headers: { cookie } },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "session.delete.unauth",
              "DELETE /api/session without credentials returns 401",
              "/api/session",
              { method: "DELETE" },
            ),
          );

          // Passkeys: a seeded credential plus the signed-in and agent lanes.
          await resetParityDatabase(database);
          const agentBearer = await withSeed(database, async (client) => {
            await seedPasskey(client, {
              id: "cred-1",
              publicKey: [1, 2, 3],
              transports: ["internal"],
              deviceType: "singleDevice",
              backedUp: false,
              nickname: "Phone",
              rpId: "localhost",
            });
            const agent = await seedAgent(client, "agent-1");
            return { authorization: `Bearer ${agent.token}` };
          });

          cases.push(
            await captureEntry(
              server,
              "passkeys.available.public",
              "GET /api/passkeys/available is public, no-store, and reports the seeded credential",
              "/api/passkeys/available",
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.list.human",
              "GET /api/passkeys lists the seeded credential for a human",
              "/api/passkeys",
              { headers: HUMAN_BEARER },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.list.agent",
              "GET /api/passkeys rejects an agent with 403",
              "/api/passkeys",
              { headers: agentBearer },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.list.unauth",
              "GET /api/passkeys without credentials returns 401",
              "/api/passkeys",
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.options.human",
              "POST /api/passkeys/options returns registration options for a human",
              "/api/passkeys/options",
              { method: "POST", headers: HUMAN_BEARER },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.options.agent",
              "POST /api/passkeys/options rejects an agent with 403",
              "/api/passkeys/options",
              { method: "POST", headers: agentBearer },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.register.invalid-challenge",
              "POST /api/passkeys with an unknown challenge returns 400",
              "/api/passkeys",
              {
                method: "POST",
                headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
                body: JSON.stringify({
                  challengeId: "unknown-challenge",
                  response: {},
                }),
              },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.register.agent",
              "POST /api/passkeys rejects an agent with 403",
              "/api/passkeys",
              {
                method: "POST",
                headers: { ...agentBearer, ...JSON_HEADERS },
                body: JSON.stringify({
                  challengeId: "unknown-challenge",
                  response: {},
                }),
              },
            ),
          );

          const loginOptions = await captureCase(
            server,
            "passkeys.login-options.available",
            "POST /api/session/passkey/options returns login options for the seeded credential",
            "/api/session/passkey/options",
            { method: "POST" },
          );
          cases.push(loginOptions.entry);
          const loginOptionsBody = JSON.parse(
            loginOptions.captured.rawBody,
          ) as { challengeId: string };
          assert.equal(typeof loginOptionsBody.challengeId, "string");

          cases.push(
            await captureEntry(
              server,
              "passkeys.login.bad-assertion",
              "POST /api/session/passkey with a bad assertion returns 401",
              "/api/session/passkey",
              {
                method: "POST",
                headers: JSON_HEADERS,
                body: JSON.stringify({
                  challengeId: loginOptionsBody.challengeId,
                  response: { id: "cred-1" },
                }),
              },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.login.missing-challenge-id",
              "POST /api/session/passkey without a challengeId returns 400",
              "/api/session/passkey",
              {
                method: "POST",
                headers: JSON_HEADERS,
                body: JSON.stringify({ response: {} }),
              },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.login.unknown-challenge",
              "POST /api/session/passkey with an unknown challenge returns 401",
              "/api/session/passkey",
              {
                method: "POST",
                headers: JSON_HEADERS,
                body: JSON.stringify({
                  challengeId: "unknown-challenge",
                  response: { id: "cred-1" },
                }),
              },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.delete.success",
              "DELETE /api/passkeys/cred-1 returns 204",
              "/api/passkeys/cred-1",
              { method: "DELETE", headers: HUMAN_BEARER },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.delete.unknown",
              "DELETE /api/passkeys/cred-missing returns 404",
              "/api/passkeys/cred-missing",
              { method: "DELETE", headers: HUMAN_BEARER },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.delete.agent",
              "DELETE /api/passkeys/cred-1 rejects an agent with 403",
              "/api/passkeys/cred-1",
              { method: "DELETE", headers: agentBearer },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "passkeys.login-options.no-passkey",
              "POST /api/session/passkey/options with no current-domain credential returns 400",
              "/api/session/passkey/options",
              { method: "POST" },
            ),
          );

          // SSE: the exact ready frame, one issue change frame, and the
          // authentication and method lanes.
          await resetParityDatabase(database);
          const streamCookie = await signIn(server);

          cases.push(
            await captureEntry(
              server,
              "sse.no-cookie",
              "GET /api/events without a session cookie returns 401",
              "/api/events",
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "sse.bearer-only",
              "GET /api/events with only a bearer token returns 401",
              "/api/events",
              { headers: HUMAN_BEARER },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "sse.non-get",
              "POST /api/events returns the route not found body",
              "/api/events",
              { method: "POST" },
            ),
          );

          const abort = new AbortController();
          const stream = await fetch(`${server.baseUrl}/api/events`, {
            headers: { cookie: streamCookie },
            signal: abort.signal,
          });
          assert.equal(stream.status, 200);
          const streamHeaders = normalizeHeaders(stream.headers);
          const streamBody = stream.body;
          assert.ok(streamBody, "event stream has no body");
          const reader = new FrameReader(streamBody);
          let projectId: number;
          try {
            const ready = await reader.nextFrame();
            assert.equal(ready, "event: ready\ndata: {}\n\n");
            cases.push({
              id: "sse.ready-frame",
              description: "GET /api/events emits the exact ready frame",
              status: stream.status,
              headers: streamHeaders,
              body: ready,
            });

            const project = await fetch(`${server.baseUrl}/api/projects`, {
              method: "POST",
              headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
              body: JSON.stringify({ key: "SSE", name: "SSE stream" }),
            });
            assert.equal(project.status, 201);
            const projectBody = (await project.json()) as {
              project: { id: number; key: string };
            };
            assert.equal(projectBody.project.key, "SSE");
            projectId = projectBody.project.id;

            const createdIssue = await fetch(`${server.baseUrl}/api/issues`, {
              method: "POST",
              headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
              body: JSON.stringify({ project: "SSE", title: "Edge issue" }),
            });
            assert.equal(createdIssue.status, 201);
            await createdIssue.text();

            const changed = await reader.nextFrame();
            assert.equal(
              changed,
              `event: issues_changed\ndata: ${projectId}\n\n`,
            );
            cases.push({
              id: "sse.issues-changed-frame",
              description:
                "an issue written through the app emits the project id change frame",
              status: stream.status,
              headers: streamHeaders,
              body: changed,
            });
          } finally {
            abort.abort();
            await reader.cancel();
          }

          // Webhook: signature, replay, event filtering, malformed body, the
          // blank-secret lane, and the non-POST route.
          await resetParityDatabase(database);
          await withSeed(database, async (client) => {
            await seedProject(client, "TAC", "Tactics");
            await seedIssue(client, {
              project: "TAC",
              title: "Webhook issue",
              status: "in_progress",
            });
          });

          const openedBody = JSON.stringify(
            pullRequestPayload("opened", false),
          );
          const closedBody = JSON.stringify(
            pullRequestPayload("closed", true),
          );

          const webhook = async (
            target: ServerHandle,
            id: string,
            description: string,
            rawBody: string,
            options: {
              event?: string;
              signature?: string | null;
            } = {},
          ): Promise<EdgeCase> => {
            const headers: Record<string, string> = {
              "content-type": "application/json",
              "x-github-event": options.event ?? "pull_request",
            };
            const signature =
              options.signature === undefined
                ? sign(WEBHOOK_SECRET, rawBody)
                : options.signature;
            if (signature !== null) {
              headers["x-hub-signature-256"] = signature;
            }
            return captureEntry(target, id, description, "/webhooks/github", {
              method: "POST",
              headers,
              body: rawBody,
            });
          };

          const statusOfTac1 = (): Promise<string | null> =>
            withSeed(database, (client) => issueStatus(client, "TAC-1"));

          cases.push(
            await webhook(
              server,
              "webhook.unsigned",
              "POST /webhooks/github without a signature returns 401",
              openedBody,
              { signature: null },
            ),
          );
          assert.equal(await statusOfTac1(), "in_progress");

          cases.push(
            await webhook(
              server,
              "webhook.wrong-signature",
              "POST /webhooks/github with a wrong signature returns 401",
              openedBody,
              { signature: sign("wrong-secret", openedBody) },
            ),
          );
          assert.equal(await statusOfTac1(), "in_progress");

          cases.push(
            await webhook(
              server,
              "webhook.opened",
              "a signed opened pull request returns 200 and moves the issue to in_review",
              openedBody,
            ),
          );
          assert.equal(await statusOfTac1(), "in_review");

          cases.push(
            await webhook(
              server,
              "webhook.replay",
              "a signed replay returns 200 ignored and keeps the issue in_review",
              openedBody,
            ),
          );
          assert.equal(await statusOfTac1(), "in_review");

          cases.push(
            await webhook(
              server,
              "webhook.merged-close",
              "a signed merged close returns 200 and moves the issue to done",
              closedBody,
            ),
          );
          assert.equal(await statusOfTac1(), "done");

          cases.push(
            await webhook(
              server,
              "webhook.push-event",
              "a signed non pull_request event returns 200 ignored",
              JSON.stringify({ ref: "refs/heads/main" }),
              { event: "push" },
            ),
          );
          assert.equal(await statusOfTac1(), "done");

          cases.push(
            await webhook(
              server,
              "webhook.malformed-json",
              "a malformed body with a valid signature returns 400",
              "{not json",
            ),
          );
          assert.equal(await statusOfTac1(), "done");

          cases.push(
            await webhook(
              blankSecretServer,
              "webhook.blank-secret",
              "a blank webhook secret returns 503",
              openedBody,
            ),
          );
          assert.equal(await statusOfTac1(), "done");

          cases.push(
            await captureEntry(
              server,
              "webhook.non-post",
              "GET /webhooks/github returns the route not found body",
              "/webhooks/github",
            ),
          );

          // Static files: the fixture build, cache rules, fallback, traversal
          // rejection, a non-GET path, and a missing build.
          await resetParityDatabase(database);

          const staticEntries: EdgeCase[] = [];
          for (const spec of STATIC_REQUESTS) {
            staticEntries.push(await captureStaticFromServer(server, spec));
          }
          cases.push(...staticEntries);
          assertStaticInvariants(staticEntries);
          cases.push(
            await captureStaticFromServer(missingDistServer, MISSING_DIST_CASE),
          );

          // Path shape: unknown routes stay 404 before auth, methods are 404
          // not 405, trailing segments differ by action, and HEAD has no body.
          await resetParityDatabase(database);
          await withSeed(database, async (client) => {
            await seedProject(client, "TAC", "Tactics");
            await seedIssue(client, {
              project: "TAC",
              title: "First",
              status: "todo",
            });
            await seedIssue(client, {
              project: "TAC",
              title: "Second",
              status: "todo",
            });
          });

          cases.push(
            await captureEntry(
              server,
              "path.unknown-route-before-auth",
              "GET an unknown API route without credentials returns 404, not 401",
              "/api/does-not-exist",
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.unknown-issue-action-before-auth",
              "GET an unknown issue sub-action without credentials returns 404, not 401",
              "/api/issues/TAC-1/unknown",
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.method-mismatch-projects",
              "PUT /api/projects returns 404, not 405",
              "/api/projects",
              { method: "PUT", headers: HUMAN_BEARER },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.method-mismatch-ready",
              "POST /api/ready returns 404, not 405",
              "/api/ready",
              { method: "POST" },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.issue-transition-trailing-segment",
              "POST an issue transition with a trailing slash still moves the issue",
              "/api/issues/TAC-1/transition/",
              {
                method: "POST",
                headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
                body: JSON.stringify({ to: "in_progress" }),
              },
            ),
          );
          assert.equal(
            await withSeed(database, (client) => issueStatus(client, "TAC-1")),
            "in_progress",
          );

          cases.push(
            await captureEntry(
              server,
              "path.issue-comment-trailing-segment",
              "POST an issue comment with a trailing slash still records the comment",
              "/api/issues/TAC-1/comments/",
              {
                method: "POST",
                headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
                body: JSON.stringify({ body: "hello" }),
              },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.relation-delete-exact",
              "DELETE an exact issue relation path returns the issue",
              "/api/issues/TAC-1/relations/TAC-2",
              { method: "DELETE", headers: HUMAN_BEARER },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.relation-delete-trailing-segment",
              "DELETE a relation path with a trailing slash returns 404 before auth",
              "/api/issues/TAC-1/relations/TAC-2/",
              { method: "DELETE" },
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.empty-segment",
              "GET /api//projects with an empty segment returns 404",
              "/api//projects",
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.bare-api",
              "GET /api returns the route not found body",
              "/api",
            ),
          );

          cases.push(
            await captureEntry(
              server,
              "path.head-me",
              "HEAD /api/me returns a JSON 404 without a body",
              "/api/me",
              { method: "HEAD" },
            ),
          );

          await checkJsonGolden("http-edge.json", cases);
        } finally {
          await missingDistServer.close();
          await blankSecretServer.close();
          await server.close();
        }
      },
      { label: "http edge" },
    );
  } finally {
    await rm(dist, { recursive: true, force: true });
  }
});
