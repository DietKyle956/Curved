import assert from "node:assert/strict";
import { test } from "node:test";
import {
  rustServerCommand,
  startServer,
  type ServerHandle,
} from "./lib/command.ts";
import { resetParityDatabase, withParityDatabase } from "./lib/db.ts";
import { checkJsonGolden, PARITY_UPDATE } from "./lib/golden.ts";
import {
  captureResponse,
  normalizeHeaders,
  type NormalizedHeaders,
} from "./lib/normalize.ts";

const UI_TOKEN = "parity-ui-token";
const GOLDEN = "http-sse.json";
const READY_FRAME = "event: ready\ndata: {}\n\n";
const FRAME_TIMEOUT_MS = 2000;

/**
 * One `GET /api/events` case. JSON responses store the normalized body; the
 * stream case stores the exact frames read from the response body instead.
 */
interface SseCase {
  id: string;
  status: number;
  headers: NormalizedHeaders;
  body?: string;
  frames?: string[];
}

interface SseTranscript {
  version: number;
  cases: SseCase[];
}

interface RunResult {
  transcript: SseTranscript;
  /** The server the stream case actually read from. */
  streamBaseUrl: string;
  /** How many frames the stream case read; two for ready plus change. */
  streamFrames: number;
}

/** Rejects instead of hanging when an expected frame never arrives. */
async function withTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number,
): Promise<T> {
  const timer = Promise.withResolvers<never>();
  const handle = setTimeout(() => {
    timer.reject(
      new Error(`timed out after ${timeoutMs}ms waiting for an SSE frame`),
    );
  }, timeoutMs);
  try {
    return await Promise.race([promise, timer.promise]);
  } finally {
    clearTimeout(handle);
  }
}

/**
 * Incremental reader over a streaming body. A frame ends at the exact `\n\n`
 * delimiter, so the returned string includes both newlines and is compared
 * byte-for-byte against the golden.
 */
class FrameReader {
  readonly #reader: ReadableStreamDefaultReader<Uint8Array>;
  readonly #decoder = new TextDecoder();
  #buffer = "";
  #cancelled = false;

  constructor(body: ReadableStream<Uint8Array>) {
    this.#reader = body.getReader();
  }

  async nextFrame(timeoutMs = FRAME_TIMEOUT_MS): Promise<string> {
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
        throw new Error(
          `timed out after ${timeoutMs}ms waiting for an SSE frame`,
        );
      }
      const chunk = await withTimeout(this.#reader.read(), remaining);
      if (chunk.done) {
        throw new Error("SSE stream ended before the expected frame");
      }
      this.#buffer += this.#decoder.decode(chunk.value, { stream: true });
    }
  }

  async cancel(): Promise<void> {
    if (this.#cancelled) {
      return;
    }
    this.#cancelled = true;
    try {
      await this.#reader.cancel();
    } catch {
      // The abort or the server already closed the stream.
    }
  }
}

async function captureJsonCase(
  server: ServerHandle,
  id: string,
  path: string,
  expectedStatus: number,
  init?: RequestInit,
): Promise<SseCase> {
  const response = await fetch(`${server.baseUrl}${path}`, init);
  assert.equal(response.status, expectedStatus, `${id}: status`);
  const captured = await captureResponse(response);
  return {
    id,
    status: captured.status,
    headers: captured.headers,
    body: captured.body,
  };
}

interface StreamCaseResult {
  entry: SseCase;
  baseUrl: string;
  frameCount: number;
}

/**
 * Signs in, seeds a project and an issue through the server under test, then
 * opens the stream and asserts the exact contract: headers, ready frame, and
 * one `issues_changed` frame carrying the bare project id after a human
 * comment. Ping is expected only after 25 s, so the case never waits for it.
 */
async function runStreamCase(
  server: ServerHandle,
  cookie: string,
): Promise<StreamCaseResult> {
  const baseUrl = server.baseUrl;

  const created = await fetch(`${baseUrl}/api/projects`, {
    method: "POST",
    headers: { cookie, "content-type": "application/json" },
    body: JSON.stringify({ key: "SSE", name: "SSE stream" }),
  });
  assert.equal(created.status, 201, "sse.stream: project create status");
  const project = (await created.json()) as {
    project: { id: number; key: string };
  };
  assert.equal(project.project.key, "SSE", "sse.stream: project key");
  const projectId = project.project.id;
  // A fresh reset database restarts identities, so the id is deterministic.
  assert.equal(projectId, 1, "sse.stream: project id on a fresh database");

  const issue = await fetch(`${baseUrl}/api/issues`, {
    method: "POST",
    headers: { cookie, "content-type": "application/json" },
    body: JSON.stringify({ project: "SSE", title: "Stream issue" }),
  });
  assert.equal(issue.status, 201, "sse.stream: issue create status");
  await issue.text();

  const controller = new AbortController();
  const response = await fetch(`${baseUrl}/api/events`, {
    headers: { cookie },
    signal: controller.signal,
  });
  assert.equal(response.status, 200, "sse.stream: status");
  assert.equal(
    response.headers.get("content-type"),
    "text/event-stream; charset=utf-8",
    "sse.stream: content-type",
  );
  assert.equal(
    response.headers.get("cache-control"),
    "no-cache, no-transform",
    "sse.stream: cache-control",
  );
  assert.equal(
    response.headers.get("x-accel-buffering"),
    "no",
    "sse.stream: x-accel-buffering",
  );
  assert.equal(
    response.headers.has("content-length"),
    false,
    "sse.stream: must not send content-length",
  );
  const headers = normalizeHeaders(response.headers);
  const body = response.body;
  assert.ok(body !== null, "sse.stream: response has no body");

  const reader = new FrameReader(body);
  const frames: string[] = [];
  try {
    frames.push(await reader.nextFrame());

    const comment = await fetch(`${baseUrl}/api/issues/SSE-1/comments`, {
      method: "POST",
      headers: { cookie, "content-type": "application/json" },
      body: JSON.stringify({ body: "stream comment" }),
    });
    assert.equal(comment.status, 201, "sse.stream: comment status");
    await comment.text();

    frames.push(await reader.nextFrame());
  } finally {
    controller.abort();
    await reader.cancel();
  }

  assert.equal(frames[0], READY_FRAME, "sse.stream: ready frame");
  assert.equal(
    frames[1],
    `event: issues_changed\ndata: ${projectId}\n\n`,
    "sse.stream: issues_changed frame carries the bare project id",
  );
  for (const frame of frames) {
    assert.equal(
      frame.includes("retry:"),
      false,
      `sse.stream: frames must not carry a retry directive: ` +
        JSON.stringify(frame),
    );
  }

  return {
    entry: {
      id: "sse.stream",
      status: response.status,
      headers,
      frames,
    },
    baseUrl: new URL(response.url).origin,
    frameCount: frames.length,
  };
}

/**
 * Runs the whole SSE dialogue against one server on the throwaway database.
 * The database is reset first so the project id is deterministic and a
 * previous server run leaves no session or project behind.
 */
async function runCases(
  server: ServerHandle,
  database: { name: string; url: string },
): Promise<RunResult> {
  await resetParityDatabase(database);
  const cases: SseCase[] = [];

  cases.push(
    await captureJsonCase(server, "sse.unauth", "/api/events", 401),
  );
  cases.push(
    await captureJsonCase(server, "sse.bearer-only", "/api/events", 401, {
      headers: { authorization: `Bearer ${UI_TOKEN}` },
    }),
  );
  cases.push(
    await captureJsonCase(server, "sse.non-get", "/api/events", 404, {
      method: "POST",
      headers: { authorization: `Bearer ${UI_TOKEN}` },
    }),
  );

  // The trailing-slash and stream cases need the cookie-only lane.
  const login = await fetch(`${server.baseUrl}/api/session`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ token: UI_TOKEN }),
  });
  assert.equal(login.status, 200, "sse.login: status");
  const setCookie = login.headers.get("set-cookie");
  assert.ok(setCookie !== null, "sse.login: no session cookie");
  const cookie = setCookie.split(";")[0] ?? "";
  assert.match(cookie, /^curved_session=/, "sse.login: cookie pair");

  cases.push(
    await captureJsonCase(server, "sse.trailing-slash", "/api/events/", 404, {
      headers: { cookie },
    }),
  );

  const stream = await runStreamCase(server, cookie);
  cases.push(stream.entry);

  return {
    transcript: { version: 1, cases },
    streamBaseUrl: stream.baseUrl,
    streamFrames: stream.frameCount,
  };
}

/** Wraps the golden comparison so a failure names the server that ran it. */
async function assertAgainstGolden(
  label: string,
  transcript: SseTranscript,
): Promise<void> {
  try {
    await checkJsonGolden(GOLDEN, transcript);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new Error(
      `${label} differs from ${GOLDEN}:\n${message}`,
      { cause: error },
    );
  }
}

test("http sse parity", async () => {
  await withParityDatabase(
    async (database) => {
      const serverEnv = {
        DATABASE_URL: database.url,
        CURVED_UI_TOKEN: UI_TOKEN,
        COOKIE_SECURE: "false",
      };
      const nodeServer = await startServer({ env: serverEnv });
      let rustServer: ServerHandle | undefined;
      try {
        if (!PARITY_UPDATE) {
          rustServer = await startServer({
            env: serverEnv,
            command: rustServerCommand(),
          });
        }

        // PARITY_UPDATE records the golden from the Node oracle only, so the
        // Rust comparison is skipped while the native SSE route is landing.
        const node = await runCases(nodeServer, database);
        if (PARITY_UPDATE) {
          await assertAgainstGolden("node", node.transcript);
          return;
        }
        await assertAgainstGolden("node", node.transcript);

        const rust = rustServer;
        assert.ok(rust !== undefined, "the Rust server must be running");
        const rustResult = await runCases(rust, database);
        await assertAgainstGolden("rust", rustResult.transcript);

        // Guard against a mis-selected run passing vacuously: the stream case
        // must have read its frames from each server, not from a cached copy.
        assert.equal(
          node.streamBaseUrl,
          nodeServer.baseUrl,
          "node stream case did not hit the Node server",
        );
        assert.equal(
          rustResult.streamBaseUrl,
          rust.baseUrl,
          "rust stream case did not hit the Rust server",
        );
        assert.notEqual(
          node.streamBaseUrl,
          rustResult.streamBaseUrl,
          "both stream cases hit the same server",
        );
        assert.equal(node.streamFrames, 2, "node stream case read two frames");
        assert.equal(
          rustResult.streamFrames,
          2,
          "rust stream case read two frames",
        );
      } finally {
        if (rustServer !== undefined) {
          await rustServer.close();
        }
        await nodeServer.close();
      }
    },
    { label: "http_sse" },
  );
});
