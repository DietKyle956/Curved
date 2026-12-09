import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { createApp, type App } from "../../src/adapters/http/app.ts";
import { createEventHub } from "../../src/adapters/postgres/event-hub.ts";
import { createDatabase } from "../../src/adapters/postgres/pool.ts";
import { createPorts } from "../../src/adapters/postgres/ports.ts";
import { createAgent } from "../../src/application/agents.ts";
import { createIssue, getIssue } from "../../src/application/issues.ts";
import { createProject } from "../../src/application/projects.ts";
import {
  rustServerCommand,
  withServer,
  type ServerHandle,
} from "./lib/command.ts";
import { resetParityDatabase, withParityDatabase } from "./lib/db.ts";
import { checkJsonGolden, readJsonGolden } from "./lib/golden.ts";
import {
  captureResponse,
  normalizeHeaders,
  type NormalizedHeaders,
} from "./lib/normalize.ts";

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

function request(path: string, init?: RequestInit): Request {
  return new Request(new URL(path, "http://localhost"), init);
}

async function capture(
  app: App,
  id: string,
  description: string,
  path: string,
  init?: RequestInit,
): Promise<{ entry: EdgeCase; response: Response }> {
  const inbound = request(path, init);
  const response = await app.handle(inbound);
  const captured = await captureResponse(response);
  return {
    entry: {
      id,
      description,
      status: captured.status,
      headers: captured.headers,
      body: inbound.method === "HEAD" ? "" : captured.body,
    },
    response,
  };
}

/**
 * One static SPA request, shared by the Node oracle and the Rust replay so
 * both drive the server with identical targets, methods, and captions.
 */
interface StaticCase {
  id: string;
  description: string;
  path: string;
  init?: RequestInit;
  /** Targets the app built with a missing dist instead of the fixture dist. */
  missingDist?: boolean;
}

/**
 * The static SPA golden cases in capture order: the fixture build, cache
 * rules, fallback, traversal rejection, a non-GET path, and a missing build.
 */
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
  {
    id: "static.missing-dist",
    description: "GET / with no built dist returns 503 text with no-store",
    path: "/",
    missingDist: true,
  },
];

/** Creates the fixture dist shared by the Node oracle and the Rust replay. */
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

/** Captures the shared static requests through the in-process Node app. */
async function captureStaticCases(
  app: App,
  missingDistApp: App,
): Promise<EdgeCase[]> {
  const entries: EdgeCase[] = [];
  for (const spec of STATIC_REQUESTS) {
    const target = spec.missingDist === true ? missingDistApp : app;
    const { entry } = await capture(
      target,
      spec.id,
      spec.description,
      spec.path,
      spec.init,
    );
    entries.push(entry);
  }
  return entries;
}

/** Sends one shared static request to a running server and captures it. */
async function captureStaticFromServer(
  server: ServerHandle,
  spec: StaticCase,
): Promise<EdgeCase> {
  const response = await fetch(new URL(spec.path, server.baseUrl), spec.init);
  const captured = await captureResponse(response);
  return {
    id: spec.id,
    description: spec.description,
    status: captured.status,
    headers: captured.headers,
    body: (spec.init?.method ?? "GET") === "HEAD" ? "" : captured.body,
  };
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

async function captureJson<T>(
  app: App,
  id: string,
  description: string,
  path: string,
  init?: RequestInit,
): Promise<{ entry: EdgeCase; json: T }> {
  const inbound = request(path, init);
  const response = await app.handle(inbound);
  const clone = response.clone();
  const captured = await captureResponse(clone);
  const json = (await response.json()) as T;
  return {
    entry: {
      id,
      description,
      status: captured.status,
      headers: captured.headers,
      body: captured.body,
    },
    json,
  };
}

async function signIn(app: App): Promise<string> {
  const response = await app.handle(
    request("/api/session", {
      method: "POST",
      headers: JSON_HEADERS,
      body: JSON.stringify({ token: UI_TOKEN }),
    }),
  );
  const setCookie = response.headers.get("set-cookie");
  assert.ok(setCookie, "sign-in did not set a cookie");
  const pair = setCookie.split(";")[0];
  assert.ok(pair, "sign-in cookie pair is empty");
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
        const db = createDatabase(database.url);
        const ports = createPorts(db);
        const hub = createEventHub({
          databaseUrl: database.url,
          logger: () => {},
        });
        const app = createApp({
          ports,
          events: hub,
          uiToken: UI_TOKEN,
          webhookSecret: WEBHOOK_SECRET,
          webDistDir: dist,
          logger: () => {},
        });
        const blankSecretApp = createApp({
          ports,
          events: hub,
          uiToken: UI_TOKEN,
          webhookSecret: "",
          webDistDir: dist,
          logger: () => {},
        });
        const missingDistApp = createApp({
          ports,
          events: hub,
          uiToken: UI_TOKEN,
          webhookSecret: WEBHOOK_SECRET,
          webDistDir: join(dist, "missing-dist"),
          logger: () => {},
        });
        const cases: EdgeCase[] = [];

        try {
          // Sessions: the cookie attributes are the contract; only the nonce
          // is normalized.
          await resetParityDatabase(database);
          const created = await capture(
            app,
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
          const setCookie = created.response.headers.get("set-cookie");
          assert.ok(setCookie, "session creation did not set a cookie");
          const cookie = setCookie.split(";")[0];
          assert.ok(cookie, "session cookie pair is empty");

          cases.push(
            (
              await capture(
                app,
                "session.create.wrong-token",
                "POST /api/session with a wrong token returns 401",
                "/api/session",
                {
                  method: "POST",
                  headers: JSON_HEADERS,
                  body: JSON.stringify({ token: "wrong-token" }),
                },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "session.create.wrong-content-type",
                "POST /api/session with a non-JSON content type returns 400",
                "/api/session",
                {
                  method: "POST",
                  headers: { "content-type": "text/plain" },
                  body: JSON.stringify({ token: UI_TOKEN }),
                },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "session.delete.cookie",
                "DELETE /api/session with a session cookie returns 204 and clears the cookie",
                "/api/session",
                { method: "DELETE", headers: { cookie } },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "session.delete.revoked-cookie",
                "DELETE /api/session with the revoked cookie returns 401",
                "/api/session",
                { method: "DELETE", headers: { cookie } },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "session.delete.unauth",
                "DELETE /api/session without credentials returns 401",
                "/api/session",
                { method: "DELETE" },
              )
            ).entry,
          );

          // Passkeys: a seeded credential plus the signed-in and agent lanes.
          // test/passkeys.test.ts records no successful WebAuthn ceremony
          // (its assertions use empty responses), so the deterministic lanes
          // below are the oracle: options shape, challenge consumption, and
          // the human/agent/unauth authorization split.
          await resetParityDatabase(database);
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
          const agent = await createAgent(ports, "agent-1");
          const agentBearer = {
            authorization: `Bearer ${agent.token}`,
          };

          cases.push(
            (
              await capture(
                app,
                "passkeys.available.public",
                "GET /api/passkeys/available is public, no-store, and reports the seeded credential",
                "/api/passkeys/available",
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.list.human",
                "GET /api/passkeys lists the seeded credential for a human",
                "/api/passkeys",
                { headers: HUMAN_BEARER },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.list.agent",
                "GET /api/passkeys rejects an agent with 403",
                "/api/passkeys",
                { headers: agentBearer },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.list.unauth",
                "GET /api/passkeys without credentials returns 401",
                "/api/passkeys",
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.options.human",
                "POST /api/passkeys/options returns registration options for a human",
                "/api/passkeys/options",
                { method: "POST", headers: HUMAN_BEARER },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.options.agent",
                "POST /api/passkeys/options rejects an agent with 403",
                "/api/passkeys/options",
                { method: "POST", headers: agentBearer },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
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
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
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
              )
            ).entry,
          );

          const loginOptions = await captureJson<{ challengeId: string }>(
            app,
            "passkeys.login-options.available",
            "POST /api/session/passkey/options returns login options for the seeded credential",
            "/api/session/passkey/options",
            { method: "POST" },
          );
          cases.push(loginOptions.entry);
          assert.equal(typeof loginOptions.json.challengeId, "string");

          cases.push(
            (
              await capture(
                app,
                "passkeys.login.bad-assertion",
                "POST /api/session/passkey with a bad assertion returns 401",
                "/api/session/passkey",
                {
                  method: "POST",
                  headers: JSON_HEADERS,
                  body: JSON.stringify({
                    challengeId: loginOptions.json.challengeId,
                    response: { id: "cred-1" },
                  }),
                },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.login.missing-challenge-id",
                "POST /api/session/passkey without a challengeId returns 400",
                "/api/session/passkey",
                {
                  method: "POST",
                  headers: JSON_HEADERS,
                  body: JSON.stringify({ response: {} }),
                },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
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
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.delete.success",
                "DELETE /api/passkeys/cred-1 returns 204",
                "/api/passkeys/cred-1",
                { method: "DELETE", headers: HUMAN_BEARER },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.delete.unknown",
                "DELETE /api/passkeys/cred-missing returns 404",
                "/api/passkeys/cred-missing",
                { method: "DELETE", headers: HUMAN_BEARER },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.delete.agent",
                "DELETE /api/passkeys/cred-1 rejects an agent with 403",
                "/api/passkeys/cred-1",
                { method: "DELETE", headers: agentBearer },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "passkeys.login-options.no-passkey",
                "POST /api/session/passkey/options with no current-domain credential returns 400",
                "/api/session/passkey/options",
                { method: "POST" },
              )
            ).entry,
          );

          // SSE: the exact ready frame, one issue change frame, and the
          // authentication and method lanes.
          await resetParityDatabase(database);
          const project = await createProject(ports, {
            key: "TAC",
            name: "Tactics",
          });
          const streamCookie = await signIn(app);

          cases.push(
            (
              await capture(
                app,
                "sse.no-cookie",
                "GET /api/events without a session cookie returns 401",
                "/api/events",
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "sse.bearer-only",
                "GET /api/events with only a bearer token returns 401",
                "/api/events",
                { headers: HUMAN_BEARER },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "sse.non-get",
                "POST /api/events returns the route not found body",
                "/api/events",
                { method: "POST" },
              )
            ).entry,
          );

          const abort = new AbortController();
          const stream = await app.handle(
            request("/api/events", {
              headers: { cookie: streamCookie },
              signal: abort.signal,
            }),
          );
          assert.equal(stream.status, 200);
          const streamHeaders = normalizeHeaders(stream.headers);
          const streamBody = stream.body;
          assert.ok(streamBody, "event stream has no body");
          const reader = new FrameReader(streamBody);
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

            const createdIssue = await app.handle(
              request("/api/issues", {
                method: "POST",
                headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
                body: JSON.stringify({ project: "TAC", title: "Edge issue" }),
              }),
            );
            assert.equal(createdIssue.status, 201);
            await createdIssue.text();

            const changed = await reader.nextFrame();
            assert.equal(
              changed,
              `event: issues_changed\ndata: ${project.id}\n\n`,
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
          await createProject(ports, { key: "TAC", name: "Tactics" });
          await createIssue(ports, {
            project: "TAC",
            title: "Webhook issue",
            status: "in_progress",
          });

          const openedBody = JSON.stringify(
            pullRequestPayload("opened", false),
          );
          const closedBody = JSON.stringify(
            pullRequestPayload("closed", true),
          );

          const webhook = async (
            id: string,
            description: string,
            rawBody: string,
            options: {
              event?: string;
              signature?: string | null;
            } = {},
            target: App = app,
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
            const captured = await capture(
              target,
              id,
              description,
              "/webhooks/github",
              { method: "POST", headers, body: rawBody },
            );
            return captured.entry;
          };

          cases.push(
            await webhook(
              "webhook.unsigned",
              "POST /webhooks/github without a signature returns 401",
              openedBody,
              { signature: null },
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "in_progress");

          cases.push(
            await webhook(
              "webhook.wrong-signature",
              "POST /webhooks/github with a wrong signature returns 401",
              openedBody,
              { signature: sign("wrong-secret", openedBody) },
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "in_progress");

          cases.push(
            await webhook(
              "webhook.opened",
              "a signed opened pull request returns 200 and moves the issue to in_review",
              openedBody,
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "in_review");

          cases.push(
            await webhook(
              "webhook.replay",
              "a signed replay returns 200 ignored and keeps the issue in_review",
              openedBody,
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "in_review");

          cases.push(
            await webhook(
              "webhook.merged-close",
              "a signed merged close returns 200 and moves the issue to done",
              closedBody,
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "done");

          cases.push(
            await webhook(
              "webhook.push-event",
              "a signed non pull_request event returns 200 ignored",
              JSON.stringify({ ref: "refs/heads/main" }),
              { event: "push" },
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "done");

          cases.push(
            await webhook(
              "webhook.malformed-json",
              "a malformed body with a valid signature returns 400",
              "{not json",
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "done");

          cases.push(
            await webhook(
              "webhook.blank-secret",
              "a blank webhook secret returns 503",
              openedBody,
              {},
              blankSecretApp,
            ),
          );
          assert.equal((await getIssue(ports, "TAC-1")).status, "done");

          cases.push(
            (
              await capture(
                app,
                "webhook.non-post",
                "GET /webhooks/github returns the route not found body",
                "/webhooks/github",
              )
            ).entry,
          );

          // Static files: the fixture build, cache rules, fallback, traversal
          // rejection, a non-GET path, and a missing build. The request list
          // is shared with the Rust replay below.
          await resetParityDatabase(database);

          cases.push(...(await captureStaticCases(app, missingDistApp)));

          // Path shape: unknown routes stay 404 before auth, methods are 404
          // not 405, trailing segments differ by action, and HEAD has no body.
          await resetParityDatabase(database);
          await createProject(ports, { key: "TAC", name: "Tactics" });
          await createIssue(ports, {
            project: "TAC",
            title: "First",
            status: "todo",
          });
          await createIssue(ports, {
            project: "TAC",
            title: "Second",
            status: "todo",
          });

          cases.push(
            (
              await capture(
                app,
                "path.unknown-route-before-auth",
                "GET an unknown API route without credentials returns 404, not 401",
                "/api/does-not-exist",
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.unknown-issue-action-before-auth",
                "GET an unknown issue sub-action without credentials returns 404, not 401",
                "/api/issues/TAC-1/unknown",
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.method-mismatch-projects",
                "PUT /api/projects returns 404, not 405",
                "/api/projects",
                { method: "PUT", headers: HUMAN_BEARER },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.method-mismatch-ready",
                "POST /api/ready returns 404, not 405",
                "/api/ready",
                { method: "POST" },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.issue-transition-trailing-segment",
                "POST an issue transition with a trailing slash still moves the issue",
                "/api/issues/TAC-1/transition/",
                {
                  method: "POST",
                  headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
                  body: JSON.stringify({ to: "in_progress" }),
                },
              )
            ).entry,
          );
          assert.equal(
            (await getIssue(ports, "TAC-1")).status,
            "in_progress",
          );

          cases.push(
            (
              await capture(
                app,
                "path.issue-comment-trailing-segment",
                "POST an issue comment with a trailing slash still records the comment",
                "/api/issues/TAC-1/comments/",
                {
                  method: "POST",
                  headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
                  body: JSON.stringify({ body: "hello" }),
                },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.relation-delete-exact",
                "DELETE an exact issue relation path returns the issue",
                "/api/issues/TAC-1/relations/TAC-2",
                { method: "DELETE", headers: HUMAN_BEARER },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.relation-delete-trailing-segment",
                "DELETE a relation path with a trailing slash returns 404 before auth",
                "/api/issues/TAC-1/relations/TAC-2/",
                { method: "DELETE" },
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.empty-segment",
                "GET /api//projects with an empty segment returns 404",
                "/api//projects",
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.bare-api",
                "GET /api returns the route not found body",
                "/api",
              )
            ).entry,
          );

          cases.push(
            (
              await capture(
                app,
                "path.head-me",
                "HEAD /api/me returns a JSON 404 without a body",
                "/api/me",
                { method: "HEAD" },
              )
            ).entry,
          );

          await checkJsonGolden("http-edge.json", cases);
        } finally {
          await hub.close();
          await db.close();
        }
      },
      { label: "http edge" },
    );
  } finally {
    await rm(dist, { recursive: true, force: true });
  }
});

/**
 * Replays the shared static requests against the real Rust server: first with
 * `CURVED_WEB_DIST` pointing at the fixture build, then at the same missing
 * dist path the Node app used. The Rust-owned results must match the frozen
 * golden exactly, so this fails if static serving stays Node-only.
 */
test("http edge static golden from rust", async () => {
  const dist = await createStaticFixture();
  const fixtureRequests = STATIC_REQUESTS.filter(
    (spec) => spec.missingDist !== true,
  );
  const missingDistSpec = STATIC_REQUESTS.find(
    (spec) => spec.id === "static.missing-dist",
  );
  assert.ok(
    missingDistSpec,
    "static.missing-dist missing from the request list",
  );

  try {
    await withParityDatabase(
      async (database) => {
        const serverEnv = {
          DATABASE_URL: database.url,
          CURVED_UI_TOKEN: UI_TOKEN,
          GITHUB_WEBHOOK_SECRET: WEBHOOK_SECRET,
          COOKIE_SECURE: "false",
        };
        const golden = await readJsonGolden<EdgeCase[]>("http-edge.json");
        const expectedById = new Map(
          golden.map((entry) => [entry.id, entry]),
        );
        const expectedFor = (spec: StaticCase): EdgeCase => {
          const entry = expectedById.get(spec.id);
          assert.ok(entry, `golden http-edge.json has no case ${spec.id}`);
          return entry;
        };

        await withServer(
          {
            command: rustServerCommand(),
            env: { ...serverEnv, CURVED_WEB_DIST: dist },
          },
          async (server) => {
            const actual: EdgeCase[] = [];
            for (const spec of fixtureRequests) {
              actual.push(await captureStaticFromServer(server, spec));
            }
            assert.deepEqual(actual, fixtureRequests.map(expectedFor));
            assertStaticInvariants(actual);
          },
        );

        await withServer(
          {
            command: rustServerCommand(),
            env: {
              ...serverEnv,
              CURVED_WEB_DIST: join(dist, "missing-dist"),
            },
          },
          async (server) => {
            const actual = await captureStaticFromServer(
              server,
              missingDistSpec,
            );
            assert.deepEqual(actual, expectedFor(missingDistSpec));
            assert.equal(actual.status, 503);
            assert.equal(actual.headers["cache-control"], "no-store");
            assert.equal(
              actual.headers["content-type"],
              "text/plain; charset=utf-8",
            );
            assert.match(actual.body, /The web UI is not built/);
          },
        );
      },
      { label: "http edge static" },
    );
  } finally {
    await rm(dist, { recursive: true, force: true });
  }
});
