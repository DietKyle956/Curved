import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, afterEach, before, beforeEach, test } from "node:test";
import { createApp } from "../src/adapters/http/app.ts";
import { createEventHub } from "../src/adapters/postgres/event-hub.ts";
import type { EventHub } from "../src/application/ports.ts";
import { createAgent } from "../src/application/agents.ts";
import { createIssue } from "../src/application/issues.ts";
import {
  emptyProgress,
  type Issue,
  type IssueEvent,
  type ProjectWithProgress,
} from "../src/domain/types.ts";
import { createProject } from "../src/application/projects.ts";
import { openTestDatabase, type TestDatabase } from "./helpers/db.ts";

const UI_TOKEN = "test-ui-token";
const JSON_HEADERS = { "content-type": "application/json" };
const HUMAN_BEARER = { authorization: `Bearer ${UI_TOKEN}` };

interface HttpApp {
  handle(request: Request): Promise<Response>;
}

interface Actor {
  type: "human" | "agent";
  name: string | null;
}

interface ErrorResponse {
  error: { code: string; message: string };
}

interface MeResponse {
  actor: Actor;
}

interface IssueResponse {
  issue: Issue;
}

interface IssuesResponse {
  issues: Issue[];
}

interface IssueTimelineResponse {
  issue: Issue;
  events: IssueEvent[];
  children: Array<{ key: string; title: string; status: string }>;
}

interface EventResponse {
  event: IssueEvent;
}

interface ProjectsResponse {
  projects: ProjectWithProgress[];
}

interface ProjectResponse {
  project: ProjectWithProgress;
}

interface ReadyResponse {
  ready: Issue[];
  busy: string[];
}

let testDb: TestDatabase;
let hub: EventHub;
let app: HttpApp;
let cookieHeader: string;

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
  cookieHeader = await signIn(app);
});

afterEach(async () => {
  await hub.close();
});

after(async () => {
  await testDb.close();
});

function request(
  target: HttpApp,
  path: string,
  init?: RequestInit,
): Promise<Response> {
  return target.handle(new Request(new URL(path, "http://localhost"), init));
}

/** Signs in with the UI token and returns the session cookie pair. */
async function signIn(target: HttpApp): Promise<string> {
  const response = await request(target, "/api/session", {
    method: "POST",
    headers: JSON_HEADERS,
    body: JSON.stringify({ token: UI_TOKEN }),
  });
  assert.equal(response.status, 200);
  const setCookie = response.headers.get("set-cookie");
  assert.ok(setCookie);
  const pair = setCookie.split(";")[0];
  assert.ok(pair !== undefined && pair.length > 0);
  return pair;
}

async function readJson<T>(response: Response): Promise<T> {
  return (await response.json()) as T;
}

function assertJson(response: Response): void {
  assert.match(response.headers.get("content-type") ?? "", /application\/json/);
}

async function seedProject(): Promise<void> {
  await createProject(testDb.ports, { key: "TAC", name: "Tactics" });
}

async function seedIssue(status?: string): Promise<Issue> {
  await seedProject();
  return createIssue(testDb.ports, {
    project: "TAC",
    title: "Seed issue",
    ...(status === undefined ? {} : { status }),
  });
}

test("createApp rejects an empty ui token with a message naming CURVED_UI_TOKEN", () => {
  assert.throws(
    () =>
      createApp({
        ports: testDb.ports,
        events: hub,
        uiToken: "",
        logger: () => {},
      }),
    /CURVED_UI_TOKEN/,
  );
});

test("unauthenticated API reads return 401 not_authenticated", async () => {
  const issues = await request(app, "/api/issues");
  assert.equal(issues.status, 401);
  assertJson(issues);
  assert.equal((await readJson<ErrorResponse>(issues)).error.code, "not_authenticated");

  const me = await request(app, "/api/me");
  assert.equal(me.status, 401);
  assertJson(me);
  assert.equal((await readJson<ErrorResponse>(me)).error.code, "not_authenticated");

  const projects = await request(app, "/api/projects");
  assert.equal(projects.status, 401);
  assertJson(projects);
  assert.equal(
    (await readJson<ErrorResponse>(projects)).error.code,
    "not_authenticated",
  );
});

test("session login sets an opaque cookie and logout revokes it", async () => {
  const wrong = await request(app, "/api/session", {
    method: "POST",
    headers: JSON_HEADERS,
    body: JSON.stringify({ token: "wrong-token" }),
  });
  assert.equal(wrong.status, 401);
  assertJson(wrong);
  assert.equal((await readJson<ErrorResponse>(wrong)).error.code, "not_authenticated");
  assert.equal(wrong.headers.get("set-cookie"), null);

  const login = await request(app, "/api/session", {
    method: "POST",
    headers: JSON_HEADERS,
    body: JSON.stringify({ token: UI_TOKEN }),
  });
  assert.equal(login.status, 200);
  assertJson(login);
  const loginBody = await readJson<MeResponse>(login);
  assert.deepEqual(loginBody.actor, { type: "human", name: null });

  const setCookie = login.headers.get("set-cookie");
  assert.ok(setCookie);
  const cookiePair = setCookie.split(";")[0];
  assert.ok(cookiePair !== undefined);
  assert.match(cookiePair, /^curved_session=[A-Za-z0-9_-]{32}$/);
  // The cookie is a server-generated nonce, not a hash of the UI token.
  const cookieValue = cookiePair.slice(cookiePair.indexOf("=") + 1);
  assert.notEqual(
    cookieValue,
    createHash("sha256").update(UI_TOKEN, "utf8").digest("hex"),
  );
  assert.match(setCookie, /HttpOnly/i);
  assert.match(setCookie, /SameSite=Lax/i);
  assert.match(setCookie, /Path=\//);
  assert.match(setCookie, /Max-Age=2592000/);
  assert.doesNotMatch(setCookie, /(?:^|; )Secure(?:;|$)/i);

  const me = await request(app, "/api/me", {
    headers: { cookie: cookiePair },
  });
  assert.equal(me.status, 200);
  assert.deepEqual((await readJson<MeResponse>(me)).actor, {
    type: "human",
    name: null,
  });

  const logout = await request(app, "/api/session", {
    method: "DELETE",
    headers: { cookie: cookiePair },
  });
  assert.equal(logout.status, 204);
  const clearCookie = logout.headers.get("set-cookie");
  assert.ok(clearCookie);
  assert.match(clearCookie, /curved_session=/);
  assert.match(clearCookie, /Max-Age=0/i);
  assert.doesNotMatch(clearCookie, /(?:^|; )Secure(?:;|$)/i);

  // Logout deletes the session row, so the same cookie no longer authenticates.
  const afterLogout = await request(app, "/api/me", {
    headers: { cookie: cookiePair },
  });
  assert.equal(afterLogout.status, 401);
  assert.equal(
    (await readJson<ErrorResponse>(afterLogout)).error.code,
    "not_authenticated",
  );
});

test("an expired session cookie is rejected", async () => {
  const cookieValue = "expired-session";
  await testDb.db.query(
    `insert into auth_sessions (token_hash, method, credential_id, created_at, expires_at)
     values ($1, 'token', null, now() - interval '31 days', now() - interval '1 day')`,
    [createHash("sha256").update(cookieValue, "utf8").digest("hex")],
  );

  const me = await request(app, "/api/me", {
    headers: { cookie: `curved_session=${cookieValue}` },
  });
  assert.equal(me.status, 401);
  assertJson(me);
  assert.equal((await readJson<ErrorResponse>(me)).error.code, "not_authenticated");
});

test("cookieSecure marks login and logout cookies Secure", async () => {
  const secureApp = createApp({
    ports: testDb.ports,
    events: hub,
    uiToken: UI_TOKEN,
    logger: () => {},
    cookieSecure: true,
  });

  const login = await request(secureApp, "/api/session", {
    method: "POST",
    headers: JSON_HEADERS,
    body: JSON.stringify({ token: UI_TOKEN }),
  });
  assert.equal(login.status, 200);
  const setCookie = login.headers.get("set-cookie");
  assert.ok(setCookie);
  assert.match(setCookie, /(?:^|; )Secure(?:;|$)/);
  assert.match(setCookie, /HttpOnly/i);
  assert.match(setCookie, /SameSite=Lax/i);
  assert.match(setCookie, /Path=\//);
  assert.match(setCookie, /Max-Age=2592000/);

  const logout = await request(secureApp, "/api/session", {
    method: "DELETE",
    headers: { cookie: cookieHeader },
  });
  assert.equal(logout.status, 204);
  const clearCookie = logout.headers.get("set-cookie");
  assert.ok(clearCookie);
  assert.match(clearCookie, /(?:^|; )Secure(?:;|$)/);
  assert.match(clearCookie, /Max-Age=0/i);
});

test("bearer tokens resolve humans and agents, and an invalid bearer wins over a cookie", async () => {
  const human = await request(app, "/api/me", { headers: HUMAN_BEARER });
  assert.equal(human.status, 200);
  assert.deepEqual((await readJson<MeResponse>(human)).actor, {
    type: "human",
    name: null,
  });

  const created = await createAgent(testDb.ports, "agent-1");
  const agent = await request(app, "/api/me", {
    headers: { authorization: `Bearer ${created.token}` },
  });
  assert.equal(agent.status, 200);
  assert.deepEqual((await readJson<MeResponse>(agent)).actor, {
    type: "agent",
    name: "agent-1",
  });

  const invalid = await request(app, "/api/me", {
    headers: { cookie: cookieHeader, authorization: "Bearer not-a-real-token" },
  });
  assert.equal(invalid.status, 401);
  assertJson(invalid);
  assert.equal(
    (await readJson<ErrorResponse>(invalid)).error.code,
    "not_authenticated",
  );
});

test("projects list, create, human-only rule, and duplicate keys", async () => {
  await createProject(testDb.ports, { key: "TAC", name: "Tactics" });

  const list = await request(app, "/api/projects", { headers: HUMAN_BEARER });
  assert.equal(list.status, 200);
  assertJson(list);
  const projects = await readJson<ProjectsResponse>(list);
  assert.deepEqual(
    projects.projects.map((project) => project.key),
    ["TAC"],
  );
  const listed = projects.projects[0]!;
  assert.equal(listed.name, "Tactics");
  assert.equal(listed.summary, "");
  assert.equal(listed.description, "");
  assert.equal(listed.status, "planned");
  assert.equal(listed.priority, null);
  assert.equal(listed.startDate, null);
  assert.equal(listed.targetDate, null);
  assert.equal(listed.archivedAt, null);
  assert.equal(listed.nextNumber, 1);
  assert.ok(listed.id > 0);
  assert.equal(
    new Date(listed.createdAt).toISOString(),
    listed.createdAt,
  );
  assert.equal(
    new Date(listed.updatedAt).toISOString(),
    listed.updatedAt,
  );
  assert.deepEqual(listed.progress, emptyProgress());

  const created = await request(app, "/api/projects", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ key: "OPS", name: "Operations" }),
  });
  assert.equal(created.status, 201);
  assertJson(created);
  const project = (await readJson<ProjectResponse>(created)).project;
  assert.equal(project.key, "OPS");
  assert.equal(project.name, "Operations");
  assert.equal(project.summary, "");
  assert.equal(project.description, "");
  assert.equal(project.status, "planned");
  assert.equal(project.priority, null);
  assert.equal(project.startDate, null);
  assert.equal(project.targetDate, null);
  assert.equal(project.archivedAt, null);
  assert.deepEqual(project.progress, emptyProgress());

  const duplicate = await request(app, "/api/projects", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ key: "OPS", name: "Operations again" }),
  });
  assert.equal(duplicate.status, 409);
  assert.equal((await readJson<ErrorResponse>(duplicate)).error.code, "duplicate");

  const agentCreated = await createAgent(testDb.ports, "agent-1");
  const forbidden = await request(app, "/api/projects", {
    method: "POST",
    headers: {
      authorization: `Bearer ${agentCreated.token}`,
      ...JSON_HEADERS,
    },
    body: JSON.stringify({ key: "AGT", name: "Agent project" }),
  });
  assert.equal(forbidden.status, 403);
  assert.equal(
    (await readJson<ErrorResponse>(forbidden)).error.code,
    "forbidden_transition",
  );
});

test("project detail, PATCH fields, archive filtering, and validation", async () => {
  await seedProject();

  const detail = await request(app, "/api/projects/TAC", {
    headers: HUMAN_BEARER,
  });
  assert.equal(detail.status, 200);
  assertJson(detail);
  const seeded = (await readJson<ProjectResponse>(detail)).project;
  assert.equal(seeded.key, "TAC");
  assert.equal(seeded.name, "Tactics");
  assert.equal(seeded.status, "planned");
  assert.equal(seeded.archivedAt, null);
  assert.deepEqual(seeded.progress, emptyProgress());

  const patched = await request(app, "/api/projects/TAC", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({
      name: "Tactics updated",
      summary: "HTTP summary",
      description: "An HTTP description",
      status: "in_progress",
      priority: 2,
      startDate: "2026-01-01",
      targetDate: "2026-02-28",
    }),
  });
  assert.equal(patched.status, 200);
  assertJson(patched);
  const updated = (await readJson<ProjectResponse>(patched)).project;
  assert.equal(updated.key, "TAC");
  assert.equal(updated.name, "Tactics updated");
  assert.equal(updated.summary, "HTTP summary");
  assert.equal(updated.description, "An HTTP description");
  assert.equal(updated.status, "in_progress");
  assert.equal(updated.priority, 2);
  assert.equal(updated.startDate, "2026-01-01");
  assert.equal(updated.targetDate, "2026-02-28");
  assert.equal(updated.archivedAt, null);
  assert.deepEqual(updated.progress, emptyProgress());

  const cleared = await request(app, "/api/projects/TAC", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({
      priority: null,
      startDate: null,
      targetDate: null,
    }),
  });
  assert.equal(cleared.status, 200);
  const clearedProject = (await readJson<ProjectResponse>(cleared)).project;
  assert.equal(clearedProject.priority, null);
  assert.equal(clearedProject.startDate, null);
  assert.equal(clearedProject.targetDate, null);
  // Untouched fields survive the clearing patch.
  assert.equal(clearedProject.name, "Tactics updated");
  assert.equal(clearedProject.summary, "HTTP summary");
  assert.equal(clearedProject.status, "in_progress");

  const created = await request(app, "/api/projects", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ key: "OPS", name: "Operations" }),
  });
  assert.equal(created.status, 201);

  const archived = await request(app, "/api/projects/OPS", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ archived: true }),
  });
  assert.equal(archived.status, 200);
  const archivedProject = (await readJson<ProjectResponse>(archived)).project;
  assert.equal(archivedProject.key, "OPS");
  assert.ok(archivedProject.archivedAt !== null);
  if (archivedProject.archivedAt !== null) {
    assert.equal(
      new Date(archivedProject.archivedAt).toISOString(),
      archivedProject.archivedAt,
    );
  }

  const active = await request(app, "/api/projects", {
    headers: HUMAN_BEARER,
  });
  assert.equal(active.status, 200);
  assert.deepEqual(
    (await readJson<ProjectsResponse>(active)).projects.map(
      (project) => project.key,
    ),
    ["TAC"],
  );

  const withArchived = await request(app, "/api/projects?includeArchived=true", {
    headers: HUMAN_BEARER,
  });
  assert.equal(withArchived.status, 200);
  const allProjects = (await readJson<ProjectsResponse>(withArchived)).projects;
  assert.deepEqual(
    allProjects.map((project) => project.key),
    ["OPS", "TAC"],
  );
  assert.match(allProjects[0]?.archivedAt ?? "", /^\d{4}-\d{2}-\d{2}T/);
  assert.equal(allProjects[1]?.archivedAt, null);

  // Archived projects stay readable.
  const archivedDetail = await request(app, "/api/projects/OPS", {
    headers: HUMAN_BEARER,
  });
  assert.equal(archivedDetail.status, 200);
  assertJson(archivedDetail);
  assert.ok(
    (await readJson<ProjectResponse>(archivedDetail)).project.archivedAt !== null,
  );

  const restored = await request(app, "/api/projects/OPS", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ archived: false }),
  });
  assert.equal(restored.status, 200);
  assert.equal(
    (await readJson<ProjectResponse>(restored)).project.archivedAt,
    null,
  );

  const activeAgain = await request(app, "/api/projects", {
    headers: HUMAN_BEARER,
  });
  assert.deepEqual(
    (await readJson<ProjectsResponse>(activeAgain)).projects.map(
      (project) => project.key,
    ),
    ["OPS", "TAC"],
  );

  const missing = await request(app, "/api/projects/ZZZ", {
    headers: HUMAN_BEARER,
  });
  assert.equal(missing.status, 404);
  assertJson(missing);
  assert.equal((await readJson<ErrorResponse>(missing)).error.code, "not_found");

  const emptyPatch = await request(app, "/api/projects/TAC", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({}),
  });
  assert.equal(emptyPatch.status, 400);
  assertJson(emptyPatch);
  const emptyPatchBody = await readJson<ErrorResponse>(emptyPatch);
  assert.equal(emptyPatchBody.error.code, "validation");
  assert.match(emptyPatchBody.error.message, /at least one project field/);

  const badStatus = await request(app, "/api/projects/TAC", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ status: "started" }),
  });
  assert.equal(badStatus.status, 400);
  assertJson(badStatus);
  const badStatusBody = await readJson<ErrorResponse>(badStatus);
  assert.equal(badStatusBody.error.code, "validation");
  assert.match(badStatusBody.error.message, /project status "started"/);

  const keyChange = await request(app, "/api/projects/TAC", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ key: "NEW" }),
  });
  assert.equal(keyChange.status, 400);
  assertJson(keyChange);
  const keyChangeBody = await readJson<ErrorResponse>(keyChange);
  assert.equal(keyChangeBody.error.code, "validation");
  assert.match(keyChangeBody.error.message, /a project key cannot change/);

  const agentCreated = await createAgent(testDb.ports, "agent-1");
  const agentPatch = await request(app, "/api/projects/TAC", {
    method: "PATCH",
    headers: { authorization: `Bearer ${agentCreated.token}`, ...JSON_HEADERS },
    body: JSON.stringify({ name: "Agent edit" }),
  });
  assert.equal(agentPatch.status, 403);
  assertJson(agentPatch);
  assert.equal(
    (await readJson<ErrorResponse>(agentPatch)).error.code,
    "forbidden_transition",
  );
});

test("DELETE project removes it with its issues and is human-only", async () => {
  const issue = await seedIssue();
  const agent = await createAgent(testDb.ports, "agent-delete");

  const agentDelete = await request(app, "/api/projects/TAC", {
    method: "DELETE",
    headers: { authorization: `Bearer ${agent.token}`, ...JSON_HEADERS },
    body: JSON.stringify({ confirmKey: "TAC" }),
  });
  assert.equal(agentDelete.status, 403);
  assertJson(agentDelete);
  assert.equal(
    (await readJson<ErrorResponse>(agentDelete)).error.code,
    "forbidden_transition",
  );

  const missingConfirm = await request(app, "/api/projects/TAC", {
    method: "DELETE",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({}),
  });
  assert.equal(missingConfirm.status, 400);
  assertJson(missingConfirm);
  assert.equal(
    (await readJson<ErrorResponse>(missingConfirm)).error.code,
    "validation",
  );

  const wrongConfirm = await request(app, "/api/projects/TAC", {
    method: "DELETE",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ confirmKey: "OPS" }),
  });
  assert.equal(wrongConfirm.status, 400);
  assertJson(wrongConfirm);
  assert.equal(
    (await readJson<ErrorResponse>(wrongConfirm)).error.code,
    "validation",
  );

  const unknown = await request(app, "/api/projects/ZZZ", {
    method: "DELETE",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ confirmKey: "ZZZ" }),
  });
  assert.equal(unknown.status, 404);
  assertJson(unknown);
  assert.equal((await readJson<ErrorResponse>(unknown)).error.code, "not_found");

  const deleted = await request(app, "/api/projects/TAC", {
    method: "DELETE",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ confirmKey: "TAC" }),
  });
  assert.equal(deleted.status, 204);
  assert.equal(await deleted.text(), "");

  const list = await request(app, "/api/projects?includeArchived=true", {
    headers: HUMAN_BEARER,
  });
  assert.deepEqual(
    (await readJson<ProjectsResponse>(list)).projects.map((project) => project.key),
    [],
  );

  const detail = await request(app, "/api/projects/TAC", {
    headers: HUMAN_BEARER,
  });
  assert.equal(detail.status, 404);

  const issueDetail = await request(app, `/api/issues/${issue.key}`, {
    headers: HUMAN_BEARER,
  });
  assert.equal(issueDetail.status, 404);
});

test("issues create, list with filters, timeline read, and unknown keys", async () => {
  await seedProject();

  const created = await request(app, "/api/issues", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ project: "TAC", title: "First issue" }),
  });
  assert.equal(created.status, 201);
  assertJson(created);
  const issue = (await readJson<IssueResponse>(created)).issue;
  assert.equal(issue.key, "TAC-1");
  assert.equal(issue.status, "backlog");
  assert.ok(Array.isArray(issue.allowedTransitions));
  assert.ok(issue.allowedTransitions.includes("todo"));

  const second = await request(app, "/api/issues", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({
      project: "TAC",
      title: "Second issue",
      status: "todo",
      parent: "TAC-1",
    }),
  });
  assert.equal(second.status, 201);
  assertJson(second);
  const child = (await readJson<IssueResponse>(second)).issue;
  assert.equal(child.key, "TAC-2");
  assert.equal(child.parentKey, "TAC-1");

  const all = await request(app, "/api/issues?project=TAC", {
    headers: HUMAN_BEARER,
  });
  assert.equal(all.status, 200);
  assert.equal((await readJson<IssuesResponse>(all)).issues.length, 2);

  const filtered = await request(app, "/api/issues?project=TAC&status=todo", {
    headers: HUMAN_BEARER,
  });
  assert.equal(filtered.status, 200);
  const filteredIssues = (await readJson<IssuesResponse>(filtered)).issues;
  assert.deepEqual(
    filteredIssues.map((entry) => entry.key),
    ["TAC-2"],
  );

  const badStatus = await request(app, "/api/issues?project=TAC&status=nope", {
    headers: HUMAN_BEARER,
  });
  assert.equal(badStatus.status, 400);
  assert.equal((await readJson<ErrorResponse>(badStatus)).error.code, "validation");

  const show = await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER });
  assert.equal(show.status, 200);
  assertJson(show);
  const timeline = await readJson<IssueTimelineResponse>(show);
  assert.equal(timeline.issue.key, "TAC-1");
  assert.equal(timeline.issue.parentKey, null);
  assert.deepEqual(timeline.children, [
    { key: "TAC-2", title: "Second issue", status: "todo" },
  ]);
  assert.equal(timeline.events[0]?.kind, "created");
  assert.equal(timeline.events[0]?.actorType, "human");
  assert.equal(
    new Date(timeline.events[0]!.createdAt).toISOString(),
    timeline.events[0]!.createdAt,
  );

  const childShow = await request(app, "/api/issues/TAC-2", {
    headers: HUMAN_BEARER,
  });
  assert.equal(childShow.status, 200);
  assertJson(childShow);
  const childTimeline = await readJson<IssueTimelineResponse>(childShow);
  assert.equal(childTimeline.issue.parentKey, "TAC-1");
  assert.deepEqual(childTimeline.children, []);

  const missing = await request(app, "/api/issues/ZZZ-1", {
    headers: HUMAN_BEARER,
  });
  assert.equal(missing.status, 404);
  assert.equal((await readJson<ErrorResponse>(missing)).error.code, "not_found");
});

test("issues reject a parent from another project over HTTP", async () => {
  await seedProject();

  const parent = await request(app, "/api/issues", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ project: "TAC", title: "Parent issue" }),
  });
  assert.equal(parent.status, 201);
  const parentIssue = (await readJson<IssueResponse>(parent)).issue;
  assert.equal(parentIssue.key, "TAC-1");

  const otherProject = await request(app, "/api/projects", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ key: "OPS", name: "Operations" }),
  });
  assert.equal(otherProject.status, 201);

  const crossProject = await request(app, "/api/issues", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({
      project: "OPS",
      title: "Cross-project child",
      parent: "TAC-1",
    }),
  });
  assert.equal(crossProject.status, 400);
  assertJson(crossProject);
  const crossProjectBody = await readJson<ErrorResponse>(crossProject);
  assert.equal(crossProjectBody.error.code, "validation");
  assert.match(crossProjectBody.error.message, /is in project/);

  const ops = await request(app, "/api/issues?project=OPS", {
    headers: HUMAN_BEARER,
  });
  assert.equal(ops.status, 200);
  assert.deepEqual((await readJson<IssuesResponse>(ops)).issues, []);
});

test("PATCH updates an issue for humans and forbids agents", async () => {
  await seedIssue("todo");

  const patched = await request(app, "/api/issues/TAC-1", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({
      title: "Renamed issue",
      description: "A longer description",
      priority: 1,
    }),
  });
  assert.equal(patched.status, 200);
  assertJson(patched);
  const issue = (await readJson<IssueResponse>(patched)).issue;
  assert.equal(issue.title, "Renamed issue");
  assert.equal(issue.description, "A longer description");
  assert.equal(issue.priority, 1);

  const projectChange = await request(app, "/api/issues/TAC-1", {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ project: "OPS" }),
  });
  assert.equal(projectChange.status, 400);
  assertJson(projectChange);
  const projectChangeBody = await readJson<ErrorResponse>(projectChange);
  assert.equal(projectChangeBody.error.code, "validation");
  assert.match(
    projectChangeBody.error.message,
    /an issue's project cannot change/,
  );

  const created = await createAgent(testDb.ports, "agent-1");
  const forbidden = await request(app, "/api/issues/TAC-1", {
    method: "PATCH",
    headers: { authorization: `Bearer ${created.token}`, ...JSON_HEADERS },
    body: JSON.stringify({ title: "Agent edit" }),
  });
  assert.equal(forbidden.status, 403);
  assert.equal(
    (await readJson<ErrorResponse>(forbidden)).error.code,
    "forbidden_transition",
  );
});

test("spec creation and PATCH rules over HTTP, plus progress exclusion", async () => {
  await seedProject();

  const created = await request(app, "/api/issues", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ project: "TAC", title: "Spec plan", spec: true }),
  });
  assert.equal(created.status, 201);
  const spec = (await readJson<IssueResponse>(created)).issue;
  assert.equal(spec.status, "todo");
  assert.equal(spec.isSpec, true);
  assert.deepEqual(spec.allowedTransitions, ["in_progress"]);

  const badStatus = await request(app, "/api/issues", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({
      project: "TAC",
      title: "Backlog spec",
      spec: true,
      status: "backlog",
    }),
  });
  assert.equal(badStatus.status, 400);
  assert.equal((await readJson<ErrorResponse>(badStatus)).error.code, "validation");

  const agent = await createAgent(testDb.ports, "agent-1");
  const agentSpec = await request(app, "/api/issues", {
    method: "POST",
    headers: { authorization: `Bearer ${agent.token}`, ...JSON_HEADERS },
    body: JSON.stringify({ project: "TAC", title: "Agent spec", spec: true }),
  });
  assert.equal(agentSpec.status, 403);
  assert.equal(
    (await readJson<ErrorResponse>(agentSpec)).error.code,
    "forbidden_transition",
  );

  const regular = await request(app, "/api/issues", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ project: "TAC", title: "Regular work" }),
  });
  assert.equal(regular.status, 201);
  const regularIssue = (await readJson<IssueResponse>(regular)).issue;
  assert.equal(regularIssue.isSpec, false);

  const marked = await request(app, `/api/issues/${regularIssue.key}`, {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ spec: true }),
  });
  assert.equal(marked.status, 200);
  const markedIssue = (await readJson<IssueResponse>(marked)).issue;
  assert.equal(markedIssue.isSpec, true);
  assert.equal(markedIssue.status, "todo");
  const markedTimeline = await readJson<IssueTimelineResponse>(
    await request(app, `/api/issues/${regularIssue.key}`, {
      headers: HUMAN_BEARER,
    }),
  );
  assert.deepEqual(
    markedTimeline.events.map((event) => event.kind),
    ["created", "spec", "status"],
  );

  const unmark = await request(app, `/api/issues/${regularIssue.key}`, {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ spec: false }),
  });
  assert.equal(unmark.status, 200);
  const unmarkedIssue = (await readJson<IssueResponse>(unmark)).issue;
  assert.equal(unmarkedIssue.isSpec, false);
  assert.equal(unmarkedIssue.status, "todo");

  const review = await createIssue(testDb.ports, {
    project: "TAC",
    title: "Review target",
    status: "todo",
  });
  await request(app, `/api/issues/${review.key}/transition`, {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ to: "in_progress" }),
  });
  await request(app, `/api/issues/${review.key}/transition`, {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ to: "in_review" }),
  });
  const reviewSpec = await request(app, `/api/issues/${review.key}`, {
    method: "PATCH",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ spec: true }),
  });
  assert.equal(reviewSpec.status, 400);
  assert.equal(
    (await readJson<ErrorResponse>(reviewSpec)).error.code,
    "validation",
  );

  const project = await readJson<ProjectResponse>(
    await request(app, "/api/projects/TAC", { headers: HUMAN_BEARER }),
  );
  assert.equal(project.project.progress.total, 2);
  assert.equal(project.project.progress.byStatus.todo, 1);
  assert.equal(project.project.progress.byStatus.in_review, 1);
});

test("transition moves an issue along legal edges and rejects illegal ones", async () => {
  await seedIssue("todo");

  const moved = await request(app, "/api/issues/TAC-1/transition", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ to: "in_progress" }),
  });
  assert.equal(moved.status, 200);
  assertJson(moved);
  const issue = (await readJson<IssueResponse>(moved)).issue;
  assert.equal(issue.status, "in_progress");

  const illegal = await request(app, "/api/issues/TAC-1/transition", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ to: "done" }),
  });
  assert.equal(illegal.status, 409);
  assert.equal(
    (await readJson<ErrorResponse>(illegal)).error.code,
    "illegal_transition",
  );
});

test("comments return a created event and reject empty bodies", async () => {
  await seedIssue("todo");

  const comment = await request(app, "/api/issues/TAC-1/comments", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ body: "  looks good  " }),
  });
  assert.equal(comment.status, 201);
  assertJson(comment);
  const event = (await readJson<EventResponse>(comment)).event;
  assert.equal(event.kind, "comment");
  assert.equal(event.actorType, "human");
  assert.equal(event.body, "looks good");

  const empty = await request(app, "/api/issues/TAC-1/comments", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ body: "   " }),
  });
  assert.equal(empty.status, 400);
  assert.equal((await readJson<ErrorResponse>(empty)).error.code, "validation");
});

test("agent claim, busy, ready, release, block, and unblock flow", async () => {
  await seedIssue("todo");
  const created = await createAgent(testDb.ports, "agent-1");
  const agent = { authorization: `Bearer ${created.token}` };

  const humanClaim = await request(app, "/api/claims/next?project=TAC", {
    method: "POST",
    headers: HUMAN_BEARER,
  });
  assert.equal(humanClaim.status, 403);
  assert.equal(
    (await readJson<ErrorResponse>(humanClaim)).error.code,
    "forbidden_transition",
  );

  const ready = await request(app, "/api/ready?project=TAC", { headers: agent });
  assert.equal(ready.status, 200);
  assertJson(ready);
  const queue = await readJson<ReadyResponse>(ready);
  assert.deepEqual(queue.busy, []);
  assert.deepEqual(
    queue.ready.map((entry) => entry.key),
    ["TAC-1"],
  );

  const claim = await request(app, "/api/claims/next?project=TAC", {
    method: "POST",
    headers: agent,
  });
  assert.equal(claim.status, 201);
  assertJson(claim);
  const claimed = (await readJson<IssueResponse>(claim)).issue;
  assert.equal(claimed.key, "TAC-1");
  assert.equal(claimed.status, "in_progress");
  assert.equal(claimed.claimedBy, "agent-1");

  await createProject(testDb.ports, { key: "OPS", name: "Operations" });
  await createIssue(testDb.ports, {
    project: "OPS",
    title: "Ops seed issue",
    status: "todo",
  });

  const again = await request(app, "/api/claims/next?project=TAC", {
    method: "POST",
    headers: agent,
  });
  assert.equal(again.status, 409);
  assert.equal((await readJson<ErrorResponse>(again)).error.code, "agent_busy");

  const busy = await request(app, "/api/ready?project=TAC", { headers: agent });
  assert.equal(busy.status, 200);
  const busyQueue = await readJson<ReadyResponse>(busy);
  assert.deepEqual(busyQueue.busy, ["TAC-1"]);
  assert.equal(busyQueue.ready.length, 0);

  await createIssue(testDb.ports, {
    project: "TAC",
    title: "Second seed issue",
    status: "todo",
  });

  const opsClaim = await request(app, "/api/claims/next?project=OPS", {
    method: "POST",
    headers: agent,
  });
  assert.equal(opsClaim.status, 201);
  const opsClaimed = (await readJson<IssueResponse>(opsClaim)).issue;
  assert.equal(opsClaimed.key, "OPS-1");
  assert.equal(opsClaimed.claimedBy, "agent-1");

  const tacBusy = await request(app, "/api/ready?project=TAC", {
    headers: agent,
  });
  assert.deepEqual((await readJson<ReadyResponse>(tacBusy)).busy, ["TAC-1"]);
  const opsBusy = await request(app, "/api/ready?project=OPS", {
    headers: agent,
  });
  assert.deepEqual((await readJson<ReadyResponse>(opsBusy)).busy, ["OPS-1"]);

  const released = await request(app, "/api/issues/TAC-1/release", {
    method: "POST",
    headers: agent,
  });
  assert.equal(released.status, 200);
  const releasedIssue = (await readJson<IssueResponse>(released)).issue;
  assert.equal(releasedIssue.status, "todo");
  assert.equal(releasedIssue.claimedBy, null);

  const tacFreed = await request(app, "/api/ready?project=TAC", {
    headers: agent,
  });
  assert.deepEqual((await readJson<ReadyResponse>(tacFreed)).busy, []);
  const opsHeld = await request(app, "/api/ready?project=OPS", {
    headers: agent,
  });
  assert.deepEqual((await readJson<ReadyResponse>(opsHeld)).busy, ["OPS-1"]);

  const reclaim = await request(app, "/api/claims/next?project=TAC", {
    method: "POST",
    headers: agent,
  });
  assert.equal(reclaim.status, 201);
  assert.equal((await readJson<IssueResponse>(reclaim)).issue.key, "TAC-1");

  const blocked = await request(app, "/api/issues/TAC-1/block", {
    method: "POST",
    headers: { ...agent, ...JSON_HEADERS },
    body: JSON.stringify({ reason: "needs input" }),
  });
  assert.equal(blocked.status, 200);
  const blockedIssue = (await readJson<IssueResponse>(blocked)).issue;
  assert.equal(blockedIssue.status, "todo");
  assert.equal(blockedIssue.claimedBy, null);
  assert.equal(blockedIssue.blockedReason, "needs input");

  const agentUnblock = await request(app, "/api/issues/TAC-1/unblock", {
    method: "POST",
    headers: agent,
  });
  assert.equal(agentUnblock.status, 403);
  assert.equal(
    (await readJson<ErrorResponse>(agentUnblock)).error.code,
    "forbidden_transition",
  );

  const humanBlock = await request(app, "/api/issues/TAC-1/block", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ reason: "human cannot block" }),
  });
  assert.equal(humanBlock.status, 403);
  assert.equal(
    (await readJson<ErrorResponse>(humanBlock)).error.code,
    "forbidden_transition",
  );

  const humanUnblock = await request(app, "/api/issues/TAC-1/unblock", {
    method: "POST",
    headers: HUMAN_BEARER,
  });
  assert.equal(humanUnblock.status, 200);
  assert.equal((await readJson<IssueResponse>(humanUnblock)).issue.blockedReason, null);
});

test("ready queue rejects a malformed project key with 400 and an unknown project with 404 while a valid filter is unchanged", async () => {
  const malformed = await request(app, "/api/ready?project=tac", {
    headers: HUMAN_BEARER,
  });
  assert.equal(malformed.status, 400);
  assertJson(malformed);
  assert.equal((await readJson<ErrorResponse>(malformed)).error.code, "validation");

  const unknown = await request(app, "/api/ready?project=ZZZ", {
    headers: HUMAN_BEARER,
  });
  assert.equal(unknown.status, 404);
  assert.equal((await readJson<ErrorResponse>(unknown)).error.code, "not_found");

  await seedIssue("todo");
  const valid = await request(app, "/api/ready?project=TAC", {
    headers: HUMAN_BEARER,
  });
  assert.equal(valid.status, 200);
  assertJson(valid);
  const queue = await readJson<ReadyResponse>(valid);
  assert.deepEqual(queue.busy, []);
  assert.deepEqual(
    queue.ready.map((entry) => entry.key),
    ["TAC-1"],
  );
});

test("claims next validates the project key before the lookup", async () => {
  const created = await createAgent(testDb.ports, "agent-1");
  const agent = { authorization: `Bearer ${created.token}` };

  const malformed = await request(app, "/api/claims/next?project=tac", {
    method: "POST",
    headers: agent,
  });
  assert.equal(malformed.status, 400);
  assertJson(malformed);
  assert.equal((await readJson<ErrorResponse>(malformed)).error.code, "validation");

  const unknown = await request(app, "/api/claims/next?project=ZZZ", {
    method: "POST",
    headers: agent,
  });
  assert.equal(unknown.status, 404);
  assert.equal((await readJson<ErrorResponse>(unknown)).error.code, "not_found");
});

test("issue labels are human-only, sorted, replaced, and recorded once", async () => {
  await seedIssue("todo");

  const applied = await request(app, "/api/issues/TAC-1/labels", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ labels: ["ui", "bug"] }),
  });
  assert.equal(applied.status, 200);
  assertJson(applied);
  assert.deepEqual((await readJson<IssueResponse>(applied)).issue.labels, [
    "bug",
    "ui",
  ]);

  const timeline = await request(app, "/api/issues/TAC-1", {
    headers: HUMAN_BEARER,
  });
  assert.equal(timeline.status, 200);
  assertJson(timeline);
  const shown = await readJson<IssueTimelineResponse>(timeline);
  assert.deepEqual(shown.issue.labels, ["bug", "ui"]);
  const labelEvents = shown.events.filter((event) => event.kind === "labels");
  assert.equal(labelEvents.length, 1);
  assert.equal(labelEvents[0]?.actorType, "human");
  assert.equal(labelEvents[0]?.fromStatus, null);
  assert.equal(labelEvents[0]?.toStatus, null);
  assert.deepEqual(JSON.parse(labelEvents[0]?.body ?? ""), {
    labels: ["bug", "ui"],
  });

  const replaced = await request(app, "/api/issues/TAC-1/labels", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ labels: ["backend"] }),
  });
  assert.equal(replaced.status, 200);
  assert.deepEqual((await readJson<IssueResponse>(replaced)).issue.labels, [
    "backend",
  ]);
  const afterReplace = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  assert.deepEqual(afterReplace.issue.labels, ["backend"]);

  const cleared = await request(app, "/api/issues/TAC-1/labels", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ labels: [] }),
  });
  assert.equal(cleared.status, 200);
  assert.deepEqual((await readJson<IssueResponse>(cleared)).issue.labels, []);
  const afterClear = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  assert.deepEqual(afterClear.issue.labels, []);

  const invalid = await request(app, "/api/issues/TAC-1/labels", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ labels: "nope" }),
  });
  assert.equal(invalid.status, 400);
  assert.equal(
    (await readJson<ErrorResponse>(invalid)).error.code,
    "validation",
  );

  const agentCreated = await createAgent(testDb.ports, "agent-1");
  const forbidden = await request(app, "/api/issues/TAC-1/labels", {
    method: "POST",
    headers: {
      authorization: `Bearer ${agentCreated.token}`,
      ...JSON_HEADERS,
    },
    body: JSON.stringify({ labels: ["ui"] }),
  });
  assert.equal(forbidden.status, 403);
  assert.equal(
    (await readJson<ErrorResponse>(forbidden)).error.code,
    "forbidden_transition",
  );
});

test("issue relations accept humans and agents, expose both directions, and ignore duplicates", async () => {
  await seedProject();
  await createIssue(testDb.ports, {
    project: "TAC",
    title: "Blocked issue",
    status: "todo",
  });
  await createIssue(testDb.ports, {
    project: "TAC",
    title: "Blocking issue",
    status: "todo",
  });

  const created = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "TAC-2" }),
  });
  assert.equal(created.status, 200);
  assertJson(created);
  const blockedIssue = (await readJson<IssueResponse>(created)).issue;
  assert.equal(blockedIssue.key, "TAC-1");
  assert.deepEqual(blockedIssue.relations.blockedBy, ["TAC-2"]);
  assert.deepEqual(blockedIssue.relations.blocks, []);

  const blocker = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-2", { headers: HUMAN_BEARER }),
  );
  assert.deepEqual(blocker.issue.relations.blocks, ["TAC-1"]);
  assert.deepEqual(blocker.issue.relations.blockedBy, []);

  const blockedTimeline = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  assert.deepEqual(blockedTimeline.issue.relations.blockedBy, ["TAC-2"]);
  const relationEvents = blockedTimeline.events.filter(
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

  const duplicate = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "TAC-2" }),
  });
  assert.equal(duplicate.status, 200);
  const afterDuplicate = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  assert.deepEqual(afterDuplicate.issue.relations.blockedBy, ["TAC-2"]);
  assert.equal(
    afterDuplicate.events.filter((event) => event.kind === "relation").length,
    1,
  );

  const removed = await request(app, "/api/issues/TAC-1/relations/TAC-2", {
    method: "DELETE",
    headers: HUMAN_BEARER,
  });
  assert.equal(removed.status, 200);
  assertJson(removed);
  const removedIssue = (await readJson<IssueResponse>(removed)).issue;
  assert.deepEqual(removedIssue.relations.blockedBy, []);
  const afterRemove = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  const removalEvents = afterRemove.events.filter(
    (event) => event.kind === "relation",
  );
  assert.equal(removalEvents.length, 2);
  assert.deepEqual(JSON.parse(removalEvents[1]?.body ?? ""), {
    blocking: "TAC-2",
    blocked: "TAC-1",
    removed: true,
  });

  const repeatRemove = await request(app, "/api/issues/TAC-1/relations/TAC-2", {
    method: "DELETE",
    headers: HUMAN_BEARER,
  });
  assert.equal(repeatRemove.status, 200);
  const afterRepeatRemove = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  assert.equal(
    afterRepeatRemove.events.filter((event) => event.kind === "relation").length,
    2,
  );

  const selfRemove = await request(app, "/api/issues/TAC-1/relations/TAC-1", {
    method: "DELETE",
    headers: HUMAN_BEARER,
  });
  assert.equal(selfRemove.status, 400);
  assert.equal(
    (await readJson<ErrorResponse>(selfRemove)).error.code,
    "validation",
  );

  const missingRemove = await request(app, "/api/issues/TAC-1/relations/ZZZ-9", {
    method: "DELETE",
    headers: HUMAN_BEARER,
  });
  assert.equal(missingRemove.status, 404);
  assert.equal(
    (await readJson<ErrorResponse>(missingRemove)).error.code,
    "not_found",
  );

  const crossProject = await createProject(testDb.ports, {
    key: "OTH",
    name: "Other",
  });
  assert.equal(crossProject.key, "OTH");
  await createIssue(testDb.ports, {
    project: "OTH",
    title: "Other blocker",
    status: "todo",
  });

  const selfRelation = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "TAC-1" }),
  });
  assert.equal(selfRelation.status, 400);
  assert.equal(
    (await readJson<ErrorResponse>(selfRelation)).error.code,
    "validation",
  );

  const missing = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "ZZZ-9" }),
  });
  assert.equal(missing.status, 404);
  assert.equal((await readJson<ErrorResponse>(missing)).error.code, "not_found");

  const agentCreated = await createAgent(testDb.ports, "agent-1");
  const agentBearer = { authorization: `Bearer ${agentCreated.token}` };

  const agentAdd = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...agentBearer, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "TAC-2" }),
  });
  assert.equal(agentAdd.status, 200);
  assertJson(agentAdd);
  const agentAddedIssue = (await readJson<IssueResponse>(agentAdd)).issue;
  assert.deepEqual(agentAddedIssue.relations.blockedBy, ["TAC-2"]);

  const agentTimeline = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  const agentRelationEvents = agentTimeline.events.filter(
    (event) => event.kind === "relation",
  );
  assert.equal(agentRelationEvents.length, 3);
  const agentEvent = agentRelationEvents[2];
  assert.equal(agentEvent?.actorType, "agent");
  assert.deepEqual(JSON.parse(agentEvent?.body ?? ""), {
    blocking: "TAC-2",
    blocked: "TAC-1",
    agent: "agent-1",
  });

  const agentDuplicate = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...agentBearer, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "TAC-2" }),
  });
  assert.equal(agentDuplicate.status, 200);
  const afterAgentDuplicate = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  assert.equal(
    afterAgentDuplicate.events.filter((event) => event.kind === "relation")
      .length,
    3,
  );

  const agentRemove = await request(app, "/api/issues/TAC-1/relations/TAC-2", {
    method: "DELETE",
    headers: agentBearer,
  });
  assert.equal(agentRemove.status, 200);
  assertJson(agentRemove);
  const afterAgentRemove = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  const agentRemovalEvents = afterAgentRemove.events.filter(
    (event) => event.kind === "relation",
  );
  assert.equal(agentRemovalEvents.length, 4);
  const agentRemoval = agentRemovalEvents[3];
  assert.equal(agentRemoval?.actorType, "agent");
  assert.deepEqual(JSON.parse(agentRemoval?.body ?? ""), {
    blocking: "TAC-2",
    blocked: "TAC-1",
    removed: true,
    agent: "agent-1",
  });

  const crossProjectAdd = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...agentBearer, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "OTH-1" }),
  });
  assert.equal(crossProjectAdd.status, 200);
  const crossProjectIssue = (await readJson<IssueResponse>(crossProjectAdd))
    .issue;
  assert.deepEqual(crossProjectIssue.relations.blockedBy, ["OTH-1"]);
  const crossProjectTimeline = await readJson<IssueTimelineResponse>(
    await request(app, "/api/issues/TAC-1", { headers: HUMAN_BEARER }),
  );
  assert.deepEqual(crossProjectTimeline.issue.relations.blockedBy, ["OTH-1"]);
});

test("the ready queue and claims skip a todo issue with an open blocker", async () => {
  await seedProject();
  await createIssue(testDb.ports, {
    project: "TAC",
    title: "Blocked issue",
    status: "todo",
  });
  await createIssue(testDb.ports, {
    project: "TAC",
    title: "Blocking issue",
    status: "todo",
  });

  const relation = await request(app, "/api/issues/TAC-1/relations", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: JSON.stringify({ blocking: "TAC-2" }),
  });
  assert.equal(relation.status, 200);

  const agentCreated = await createAgent(testDb.ports, "agent-1");
  const agent = { authorization: `Bearer ${agentCreated.token}` };

  const blockedReady = await request(app, "/api/ready?project=TAC", {
    headers: agent,
  });
  assert.equal(blockedReady.status, 200);
  assertJson(blockedReady);
  const blockedQueue = await readJson<ReadyResponse>(blockedReady);
  assert.deepEqual(blockedQueue.busy, []);
  assert.deepEqual(
    blockedQueue.ready.map((entry) => entry.key),
    ["TAC-2"],
  );

  const claimed = await request(app, "/api/claims/next?project=TAC", {
    method: "POST",
    headers: agent,
  });
  assert.equal(claimed.status, 201);
  assert.equal((await readJson<IssueResponse>(claimed)).issue.key, "TAC-2");

  const released = await request(app, "/api/issues/TAC-2/release", {
    method: "POST",
    headers: agent,
  });
  assert.equal(released.status, 200);
  assert.equal((await readJson<IssueResponse>(released)).issue.status, "todo");

  for (const to of ["in_progress", "in_review", "done"]) {
    const moved = await request(app, "/api/issues/TAC-2/transition", {
      method: "POST",
      headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
      body: JSON.stringify({ to }),
    });
    assert.equal(moved.status, 200);
    assert.equal((await readJson<IssueResponse>(moved)).issue.status, to);
  }

  const unblockedReady = await request(app, "/api/ready?project=TAC", {
    headers: agent,
  });
  assert.equal(unblockedReady.status, 200);
  assert.deepEqual(
    (await readJson<ReadyResponse>(unblockedReady)).ready.map(
      (entry) => entry.key,
    ),
    ["TAC-1"],
  );

  const nextClaim = await request(app, "/api/claims/next?project=TAC", {
    method: "POST",
    headers: agent,
  });
  assert.equal(nextClaim.status, 201);
  const unblockedClaim = (await readJson<IssueResponse>(nextClaim)).issue;
  assert.equal(unblockedClaim.key, "TAC-1");
  assert.equal(unblockedClaim.status, "in_progress");
});

test("responses never carry CORS headers", async () => {
  const get = await request(app, "/api/me", {
    headers: { cookie: cookieHeader },
  });
  assert.equal(get.headers.get("access-control-allow-origin"), null);

  const options = await request(app, "/api/me", { method: "OPTIONS" });
  assert.equal(options.headers.get("access-control-allow-origin"), null);
});

test("mutations require JSON content with a parseable body", async () => {
  const wrongType = await request(app, "/api/projects", {
    method: "POST",
    headers: { ...HUMAN_BEARER, "content-type": "text/plain" },
    body: JSON.stringify({ key: "BAD", name: "Bad" }),
  });
  assert.equal(wrongType.status, 400);
  assertJson(wrongType);
  assert.equal(
    (await readJson<ErrorResponse>(wrongType)).error.code,
    "validation",
  );

  const malformed = await request(app, "/api/projects", {
    method: "POST",
    headers: { ...HUMAN_BEARER, ...JSON_HEADERS },
    body: "{not json",
  });
  assert.equal(malformed.status, 400);
  assert.equal(
    (await readJson<ErrorResponse>(malformed)).error.code,
    "validation",
  );
});

test("unknown API routes return JSON 404 instead of HTML", async () => {
  const response = await request(app, "/api/does-not-exist", {
    headers: HUMAN_BEARER,
  });
  assert.equal(response.status, 404);
  assert.match(response.headers.get("content-type") ?? "", /application\/json/);
  const body = await readJson<ErrorResponse>(response);
  assert.deepEqual(body, {
    error: { code: "not_found", message: "route not found" },
  });
});

test("an unexpected non-service error returns 500 through the shared internal body", async () => {
  const logged: unknown[] = [];
  const failingApp = createApp({
    ports: {
      ...testDb.ports,
      projects: {
        ...testDb.ports.projects,
        list: async () => {
          throw new Error("boom");
        },
      },
    },
    events: hub,
    uiToken: UI_TOKEN,
    logger: (error) => {
      logged.push(error);
    },
  });

  const response = await request(failingApp, "/api/projects", {
    headers: HUMAN_BEARER,
  });
  assert.equal(response.status, 500);
  assertJson(response);
  const body = await readJson<ErrorResponse>(response);
  assert.deepEqual(body, {
    error: { code: "internal", message: "Internal server error" },
  });
  assert.equal(logged.length, 1);
  const error = logged[0];
  assert.ok(error instanceof Error);
  assert.equal(error.message, "boom");
});

test("SPA serving uses the fixture build, caches by kind, and rejects traversal", async () => {
  const dist = await mkdtemp(join(tmpdir(), "curved-http-dist-"));
  try {
    await mkdir(join(dist, "assets"));
    await writeFile(
      join(dist, "index.html"),
      "<!doctype html><html><body>curved spa shell</body></html>",
    );
    await writeFile(join(dist, "assets", "app-abc123.js"), "console.log('app');");

    const spa = createApp({
      ports: testDb.ports,
      events: hub,
      uiToken: UI_TOKEN,
      webDistDir: dist,
      logger: () => {},
    });

    const index = await request(spa, "/");
    assert.equal(index.status, 200);
    assert.match(index.headers.get("content-type") ?? "", /text\/html/);
    assert.match(index.headers.get("cache-control") ?? "", /no-cache/);
    assert.match(await index.text(), /curved spa shell/);

    const asset = await request(spa, "/assets/app-abc123.js");
    assert.equal(asset.status, 200);
    assert.match(asset.headers.get("cache-control") ?? "", /immutable/);
    assert.match(await asset.text(), /console\.log\('app'\)/);

    const clientRoute = await request(spa, "/projects/TAC");
    assert.equal(clientRoute.status, 200);
    assert.match(clientRoute.headers.get("content-type") ?? "", /text\/html/);
    assert.match(clientRoute.headers.get("cache-control") ?? "", /no-cache/);
    assert.match(await clientRoute.text(), /curved spa shell/);

    const traversal = await request(spa, "/assets/..%2F..%2Fpackage.json");
    assert.ok(
      traversal.status === 400 || traversal.status === 404,
      `expected traversal to be rejected, got ${traversal.status}`,
    );
    assert.doesNotMatch(await traversal.text(), /"name":\s*"curved"/);
  } finally {
    await rm(dist, { recursive: true, force: true });
  }
});

test("a missing web build returns 503 text explaining how to build", async () => {
  const missingDir = join(tmpdir(), `curved-http-missing-${process.pid}-${Date.now()}`);
  const spa = createApp({
    ports: testDb.ports,
    events: hub,
    uiToken: UI_TOKEN,
    webDistDir: missingDir,
    logger: () => {},
  });

  const response = await request(spa, "/");
  assert.equal(response.status, 503);
  assert.match(response.headers.get("content-type") ?? "", /text\/plain/);
  const body = await response.text();
  assert.match(body, /web\/dist/);
  assert.match(body, /build/i);
});
