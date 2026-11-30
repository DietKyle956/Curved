import assert from "node:assert/strict";
import { after, afterEach, before, beforeEach, test } from "node:test";
import { createApp } from "../src/adapters/http/app.ts";
import { createEventHub } from "../src/adapters/postgres/event-hub.ts";
import { createAgent } from "../src/application/agents.ts";
import type { EventHub } from "../src/application/ports.ts";
import { createProject } from "../src/application/projects.ts";
import { openTestDatabase, type TestDatabase } from "./helpers/db.ts";

const UI_TOKEN = "test-ui-token";
const JSON_HEADERS = { "content-type": "application/json" };
const HUMAN_HEADERS = {
  authorization: `Bearer ${UI_TOKEN}`,
  ...JSON_HEADERS,
};

interface HttpApp {
  handle(request: Request): Promise<Response>;
}

interface FeaturePayload {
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

interface FeatureResponse {
  feature: FeaturePayload;
}

interface FeaturesResponse {
  features: FeaturePayload[];
}

interface ErrorResponse {
  error: { code: string; message: string };
}

let testDb: TestDatabase;
let hub: EventHub;
let app: HttpApp;

before(async () => {
  testDb = await openTestDatabase();
});

beforeEach(async () => {
  await testDb.reset();
  hub = createEventHub({
    databaseUrl: testDb.databaseUrl,
    logger: () => {},
  });
  app = createApp({
    ports: testDb.ports,
    events: hub,
    uiToken: UI_TOKEN,
    logger: () => {},
  });
});

afterEach(async () => {
  await hub.close();
});

after(async () => {
  await testDb.close();
});

function request(
  path: string,
  init?: RequestInit,
): Promise<Response> {
  return app.handle(new Request(new URL(path, "http://localhost"), init));
}

async function readJson<T>(response: Response): Promise<T> {
  return (await response.json()) as T;
}

async function assertErrorCode(
  response: Response,
  status: number,
  code: string,
): Promise<void> {
  assert.equal(response.status, status);
  assert.match(response.headers.get("content-type") ?? "", /application\/json/);
  assert.equal((await readJson<ErrorResponse>(response)).error.code, code);
}

async function seedProject(key = "TAC"): Promise<void> {
  await createProject(testDb.ports, { key, name: "Tactics" });
}

async function agentHeaders(name = "agent-1"): Promise<Record<string, string>> {
  const agent = await createAgent(testDb.ports, name);
  return {
    authorization: `Bearer ${agent.token}`,
    ...JSON_HEADERS,
  };
}

function postFeature(
  project: string,
  payload: unknown,
  headers: Record<string, string> = HUMAN_HEADERS,
): Promise<Response> {
  return request(`/api/projects/${project}/features`, {
    method: "POST",
    headers,
    body: JSON.stringify(payload),
  });
}

function patchFeature(
  project: string,
  number: number | string,
  payload: unknown,
  headers: Record<string, string> = HUMAN_HEADERS,
): Promise<Response> {
  return request(`/api/projects/${project}/features/${number}`, {
    method: "PATCH",
    headers,
    body: JSON.stringify(payload),
  });
}

async function createFeatureAsHuman(
  project: string,
  title: string,
): Promise<FeaturePayload> {
  const response = await postFeature(project, { title });
  assert.equal(response.status, 201);
  return (await readJson<FeatureResponse>(response)).feature;
}

test("POST /api/projects/:key/features creates a planned feature as a human", async () => {
  await seedProject();

  const response = await postFeature("TAC", { title: "  Ship it  " });
  assert.equal(response.status, 201);
  assert.match(response.headers.get("content-type") ?? "", /application\/json/);
  const { feature } = await readJson<FeatureResponse>(response);
  assert.equal(feature.number, 1);
  assert.equal(feature.projectKey, "TAC");
  assert.ok(Number.isInteger(feature.projectId) && feature.projectId > 0);
  assert.ok(Number.isInteger(feature.id) && feature.id > 0);
  assert.equal(feature.title, "Ship it");
  assert.equal(feature.description, "");
  assert.equal(feature.status, "planned");
  assert.deepEqual(feature.allowedTransitions, ["in_progress"]);
  assert.match(feature.createdAt, /^\d{4}-\d{2}-\d{2}T/);
  assert.match(feature.updatedAt, /^\d{4}-\d{2}-\d{2}T/);

  const withDescription = await postFeature("TAC", {
    title: "Second",
    description: "  still padded  ",
  });
  assert.equal(withDescription.status, 201);
  const second = (await readJson<FeatureResponse>(withDescription)).feature;
  assert.equal(second.number, 2);
  assert.equal(second.description, "  still padded  ");
});

test("POST /api/projects/:key/features accepts an agent bearer", async () => {
  await seedProject();

  const response = await postFeature(
    "TAC",
    { title: "Agent plan" },
    await agentHeaders(),
  );
  assert.equal(response.status, 201);
  const { feature } = await readJson<FeatureResponse>(response);
  assert.equal(feature.number, 1);
  assert.equal(feature.status, "planned");
  assert.equal(feature.title, "Agent plan");
});

test("POST /api/projects/:key/features rejects unauthenticated, blank, and unknown-project requests", async () => {
  await seedProject();

  const unauthenticated = await postFeature(
    "TAC",
    { title: "Anon" },
    JSON_HEADERS,
  );
  await assertErrorCode(unauthenticated, 401, "not_authenticated");

  const blank = await postFeature("TAC", { title: "   " });
  await assertErrorCode(blank, 400, "validation");

  const unknown = await postFeature("NOPE", { title: "Orphan" });
  await assertErrorCode(unknown, 404, "not_found");
});

test("GET /api/projects/:key/features lists in number order and filters by status", async () => {
  await seedProject();
  const first = await createFeatureAsHuman("TAC", "One");
  const second = await createFeatureAsHuman("TAC", "Two");
  await createFeatureAsHuman("TAC", "Three");
  assert.equal(first.number, 1);
  assert.equal(second.number, 2);

  const started = await patchFeature("TAC", 2, { status: "in_progress" });
  assert.equal(started.status, 200);

  const all = await request("/api/projects/TAC/features", {
    headers: HUMAN_HEADERS,
  });
  assert.equal(all.status, 200);
  const listed = await readJson<FeaturesResponse>(all);
  assert.deepEqual(
    listed.features.map((feature) => feature.number),
    [1, 2, 3],
  );
  assert.deepEqual(
    listed.features.map((feature) => feature.status),
    ["planned", "in_progress", "planned"],
  );
  assert.deepEqual(listed.features[1]?.allowedTransitions, [
    "planned",
    "done",
  ]);

  const filtered = await request(
    "/api/projects/TAC/features?status=in_progress",
    { headers: HUMAN_HEADERS },
  );
  assert.equal(filtered.status, 200);
  const inProgress = await readJson<FeaturesResponse>(filtered);
  assert.deepEqual(
    inProgress.features.map((feature) => feature.number),
    [2],
  );
  assert.equal(inProgress.features[0]?.status, "in_progress");

  const none = await request("/api/projects/TAC/features?status=done", {
    headers: HUMAN_HEADERS,
  });
  assert.equal(none.status, 200);
  assert.deepEqual((await readJson<FeaturesResponse>(none)).features, []);
});

test("GET /api/projects/:key/features requires authentication and an existing project", async () => {
  await seedProject();

  const unauthenticated = await request("/api/projects/TAC/features");
  await assertErrorCode(unauthenticated, 401, "not_authenticated");

  const unknown = await request("/api/projects/NOPE/features", {
    headers: HUMAN_HEADERS,
  });
  await assertErrorCode(unknown, 404, "not_found");
});

test("PATCH /api/projects/:key/features/:number walks start, defer, done, and reopen", async () => {
  await seedProject();
  await createFeatureAsHuman("TAC", "Lifecycle");

  const started = await patchFeature("TAC", 1, { status: "in_progress" });
  assert.equal(started.status, 200);
  const inProgress = (await readJson<FeatureResponse>(started)).feature;
  assert.equal(inProgress.status, "in_progress");
  assert.deepEqual(inProgress.allowedTransitions, ["planned", "done"]);
  assert.equal(inProgress.number, 1);

  const deferred = await patchFeature("TAC", 1, { status: "planned" });
  assert.equal(deferred.status, 200);
  const planned = (await readJson<FeatureResponse>(deferred)).feature;
  assert.equal(planned.status, "planned");
  assert.deepEqual(planned.allowedTransitions, ["in_progress"]);

  await patchFeature("TAC", 1, { status: "in_progress" });
  const done = await patchFeature("TAC", 1, { status: "done" });
  assert.equal(done.status, 200);
  const completed = (await readJson<FeatureResponse>(done)).feature;
  assert.equal(completed.status, "done");
  assert.deepEqual(completed.allowedTransitions, ["in_progress"]);

  const reopened = await patchFeature("TAC", 1, { status: "in_progress" });
  assert.equal(reopened.status, 200);
  const reopenedFeature = (await readJson<FeatureResponse>(reopened)).feature;
  assert.equal(reopenedFeature.status, "in_progress");
  assert.deepEqual(reopenedFeature.allowedTransitions, ["planned", "done"]);
});

test("PATCH /api/projects/:key/features/:number is human only and enforces the status graph", async () => {
  await seedProject();
  await createFeatureAsHuman("TAC", "Guarded");

  const agent = await patchFeature(
    "TAC",
    1,
    { status: "in_progress" },
    await agentHeaders(),
  );
  await assertErrorCode(agent, 403, "forbidden_transition");

  const skip = await patchFeature("TAC", 1, { status: "done" });
  await assertErrorCode(skip, 409, "illegal_transition");

  const badStatus = await patchFeature("TAC", 1, { status: "nope" });
  await assertErrorCode(badStatus, 400, "validation");
});

test("PATCH /api/projects/:key/features/:number 404s for an unknown feature or project", async () => {
  await seedProject();

  const unknownFeature = await patchFeature("TAC", 99, {
    status: "in_progress",
  });
  await assertErrorCode(unknownFeature, 404, "not_found");

  const unknownProject = await patchFeature("NOPE", 1, {
    status: "in_progress",
  });
  await assertErrorCode(unknownProject, 404, "not_found");
});

test("feature routes 404 on malformed segments and unsupported methods", async () => {
  await seedProject();
  await createFeatureAsHuman("TAC", "Routing");

  const patchBody = JSON.stringify({ status: "in_progress" });
  const cases: Array<{ method: string; path: string; body?: string }> = [
    { method: "GET", path: "/api/projects/TAC/features/abc" },
    { method: "PATCH", path: "/api/projects/TAC/features/0", body: patchBody },
    { method: "PATCH", path: "/api/projects/TAC/features/-1", body: patchBody },
    { method: "PATCH", path: "/api/projects/TAC/features/1.5", body: patchBody },
    { method: "PATCH", path: "/api/projects/TAC/features/1/extra", body: patchBody },
    { method: "GET", path: "/api/projects/TAC/features/1" },
    {
      method: "POST",
      path: "/api/projects/TAC/features/1",
      body: JSON.stringify({ title: "Nested" }),
    },
    { method: "PATCH", path: "/api/projects/TAC/features", body: patchBody },
    { method: "PUT", path: "/api/projects/TAC/features", body: patchBody },
    { method: "DELETE", path: "/api/projects/TAC/features" },
    { method: "DELETE", path: "/api/projects/TAC/features/1" },
  ];

  for (const route of cases) {
    const response = await request(route.path, {
      method: route.method,
      headers: HUMAN_HEADERS,
      ...(route.body === undefined ? {} : { body: route.body }),
    });
    assert.equal(
      response.status,
      404,
      `${route.method} ${route.path} should be route-not-found`,
    );
    const body = await readJson<ErrorResponse>(response);
    assert.equal(body.error.code, "not_found");
    assert.equal(body.error.message, "route not found");
  }
});
