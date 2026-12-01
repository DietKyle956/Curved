import assert from "node:assert/strict";
import { after, before, beforeEach, test } from "node:test";
import { ServiceError, type ErrorCode } from "../src/domain/errors.ts";
import { createAgent } from "../src/application/agents.ts";
import {
  createIssue,
  getIssue,
  getIssueTimeline,
  moveIssue,
  updateIssue,
} from "../src/application/issues.ts";
import { createProject, getProject } from "../src/application/projects.ts";
import { claimNext, listReady } from "../src/application/queue.ts";
import type { Issue } from "../src/domain/types.ts";
import { openTestDatabase, type TestDatabase } from "./helpers/db.ts";

let testDb: TestDatabase;

before(async () => {
  testDb = await openTestDatabase();
});

beforeEach(async () => {
  await testDb.reset();
});

after(async () => {
  await testDb.close();
});

function rejectsWithServiceCode(code: ErrorCode): (error: unknown) => boolean {
  return (error: unknown) => {
    assert.ok(error instanceof ServiceError, `expected ServiceError, got ${String(error)}`);
    assert.equal(error.code, code);
    return true;
  };
}

async function seedProject(key = "TAC"): Promise<void> {
  await createProject(testDb.ports, { key, name: key });
}

async function seedIssue(
  input: { status?: string; parent?: string; title?: string } = {},
): Promise<Issue> {
  return createIssue(testDb.ports, {
    project: "TAC",
    title: input.title ?? "Regular issue",
    status: input.status,
    parent: input.parent,
  });
}

async function seedSpec(
  input: { parent?: string; title?: string } = {},
): Promise<Issue> {
  return createIssue(testDb.ports, {
    project: "TAC",
    title: input.title ?? "Spec issue",
    parent: input.parent,
    spec: true,
  });
}

async function eventsFor(issue: Issue) {
  return testDb.ports.events.list(issue.id);
}

test("a spec is created in todo, human-owned, and a regular issue keeps the backlog default", async () => {
  await seedProject();

  const spec = await createIssue(testDb.ports, {
    project: "TAC",
    title: "Spec",
    spec: true,
  });
  assert.equal(spec.status, "todo");
  assert.equal(spec.isSpec, true);
  assert.equal(spec.claimedBy, null);
  assert.deepEqual(spec.allowedTransitions, ["in_progress"]);

  const regular = await seedIssue();
  assert.equal(regular.status, "backlog");
  assert.equal(regular.isSpec, false);

  const events = await eventsFor(spec);
  assert.equal(events.length, 1);
  assert.equal(events[0]?.kind, "created");
  assert.equal(events[0]?.toStatus, "todo");
});

test("spec creation rejects a non-todo status and non-human actors", async () => {
  await seedProject();

  await assert.rejects(
    createIssue(testDb.ports, {
      project: "TAC",
      title: "Backlog spec",
      spec: true,
      status: "backlog",
    }),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    createIssue(testDb.ports, {
      project: "TAC",
      title: "Review spec",
      spec: true,
      status: "in_review",
    }),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    createIssue(testDb.ports, {
      project: "TAC",
      title: "Agent spec",
      spec: true,
      actor: "agent",
    }),
    rejectsWithServiceCode("forbidden_transition"),
  );
  await assert.rejects(
    createIssue(testDb.ports, {
      project: "TAC",
      title: "Git spec",
      spec: true,
      actor: "git",
    }),
    rejectsWithServiceCode("forbidden_transition"),
  );

  const all = await testDb.ports.issues.list({ project: null, status: null });
  assert.deepEqual(all, []);
});

test("marking an issue as a spec appends a spec event and keeps its status", async () => {
  await seedProject();
  const issue = await seedIssue({ status: "todo" });

  const marked = await updateIssue(testDb.ports, { key: issue.key, spec: true });
  assert.equal(marked.isSpec, true);
  assert.equal(marked.status, "todo");
  assert.deepEqual(marked.allowedTransitions, ["in_progress"]);

  const events = await eventsFor(issue);
  assert.deepEqual(
    events.map((event) => event.kind),
    ["created", "spec"],
  );
  assert.equal(events[1]?.body, "marked as spec");
  assert.equal(events[1]?.actorType, "human");
  assert.equal(events[1]?.fromStatus, null);
  assert.equal(events[1]?.toStatus, null);
});

test("marking from backlog normalizes to todo in the same transaction, spec event first", async () => {
  await seedProject();
  const issue = await seedIssue();

  const marked = await updateIssue(testDb.ports, { key: issue.key, spec: true });
  assert.equal(marked.status, "todo");
  assert.equal(marked.isSpec, true);
  assert.equal(marked.claimedBy, null);

  const events = await eventsFor(issue);
  assert.deepEqual(
    events.map((event) => event.kind),
    ["created", "spec", "status"],
  );

  const specEvent = events[1];
  assert.equal(specEvent?.kind, "spec");
  assert.equal(specEvent?.body, "marked as spec");
  assert.equal(specEvent?.actorType, "human");
  assert.equal(specEvent?.fromStatus, null);
  assert.equal(specEvent?.toStatus, null);

  const statusEvent = events[2];
  assert.equal(statusEvent?.kind, "status");
  assert.equal(statusEvent?.fromStatus, "backlog");
  assert.equal(statusEvent?.toStatus, "todo");
  assert.equal(statusEvent?.actorType, "human");
  assert.equal(statusEvent?.body, null);
});

test("marking a claimed backlog issue clears the claim when it normalizes to todo", async () => {
  await seedProject();
  await createAgent(testDb.ports, "worker");
  const issue = await seedIssue();
  await testDb.ports.issues.updateStatus({
    id: issue.id,
    status: "backlog",
    claimedBy: "worker",
  });

  const marked = await updateIssue(testDb.ports, { key: issue.key, spec: true });
  assert.equal(marked.status, "todo");
  assert.equal(marked.claimedBy, null);

  const stored = await getIssue(testDb.ports, issue.key);
  assert.equal(stored.status, "todo");
  assert.equal(stored.claimedBy, null);

  const events = await eventsFor(issue);
  assert.deepEqual(
    events.map((event) => event.kind),
    ["created", "spec", "status"],
  );
  assert.equal(events[2]?.fromStatus, "backlog");
  assert.equal(events[2]?.toStatus, "todo");
});

test("marking from todo, in_progress, or done appends no status event", async () => {
  const statuses = ["todo", "in_progress", "done"] as const;

  for (const status of statuses) {
    await testDb.reset();
    await seedProject();
    const issue = await seedIssue({ status: "todo" });
    if (status !== "todo") {
      await testDb.ports.issues.updateStatus({
        id: issue.id,
        status,
        claimedBy: null,
      });
    }
    const before = await eventsFor(issue);

    const marked = await updateIssue(testDb.ports, { key: issue.key, spec: true });
    assert.equal(marked.isSpec, true, `isSpec for ${status}`);
    assert.equal(marked.status, status, `status preserved for ${status}`);

    const events = await eventsFor(issue);
    assert.deepEqual(
      events.map((event) => event.kind),
      ["created", "spec"],
      `event kinds for ${status}`,
    );
    assert.equal(events.length, before.length + 1, `one new event for ${status}`);
    assert.equal(events[1]?.body, "marked as spec", `spec body for ${status}`);
  }
});

test("marking an in_review issue as a spec is rejected with no event", async () => {
  await seedProject();
  const inReview = await seedIssue({ status: "todo" });
  await testDb.ports.issues.updateStatus({
    id: inReview.id,
    status: "in_review",
    claimedBy: null,
  });
  const before = await eventsFor(inReview);

  await assert.rejects(
    updateIssue(testDb.ports, { key: inReview.key, spec: true }),
    (error: unknown) => {
      assert.ok(error instanceof ServiceError);
      assert.equal(error.code, "validation");
      assert.match(error.message, /in_review/);
      return true;
    },
  );

  const stored = await getIssue(testDb.ports, inReview.key);
  assert.equal(stored.isSpec, false);
  assert.equal(stored.status, "in_review");
  assert.equal((await eventsFor(inReview)).length, before.length);
});

test("unmarking a spec is human-only, leaves its status, and appends an unmarked event", async () => {
  await seedProject();
  const spec = await seedSpec();

  const unmarked = await updateIssue(testDb.ports, { key: spec.key, spec: false });
  assert.equal(unmarked.isSpec, false);
  assert.equal(unmarked.status, "todo");

  const events = await eventsFor(spec);
  assert.deepEqual(
    events.map((event) => event.kind),
    ["created", "spec"],
  );
  assert.equal(events[1]?.body, "unmarked");

  await assert.rejects(
    updateIssue(testDb.ports, {
      key: spec.key,
      spec: true,
      actor: "agent",
    }),
    rejectsWithServiceCode("forbidden_transition"),
  );
});

test("a spec uses the three-status graph and never accepts backlog or review edges", async () => {
  await seedProject();
  const spec = await seedSpec();

  await assert.rejects(
    moveIssue(testDb.ports, { key: spec.key, to: "backlog", actor: "human" }),
    rejectsWithServiceCode("illegal_transition"),
  );
  await assert.rejects(
    moveIssue(testDb.ports, { key: spec.key, to: "done", actor: "human" }),
    rejectsWithServiceCode("illegal_transition"),
  );

  const started = await moveIssue(testDb.ports, {
    key: spec.key,
    to: "in_progress",
    actor: "human",
  });
  assert.equal(started.status, "in_progress");
  assert.deepEqual(started.allowedTransitions, ["todo", "done"]);

  await assert.rejects(
    moveIssue(testDb.ports, { key: spec.key, to: "in_review", actor: "human" }),
    rejectsWithServiceCode("illegal_transition"),
  );

  const released = await moveIssue(testDb.ports, {
    key: spec.key,
    to: "todo",
    actor: "human",
  });
  assert.equal(released.status, "todo");

  const finished = await moveIssue(testDb.ports, {
    key: spec.key,
    to: "in_progress",
    actor: "human",
  });
  assert.equal(finished.status, "in_progress");
  const done = await moveIssue(testDb.ports, {
    key: spec.key,
    to: "done",
    actor: "human",
  });
  assert.equal(done.status, "done");
  assert.deepEqual(done.allowedTransitions, ["todo"]);
});

test("agents and git are forbidden on every spec move, including the claim edge", async () => {
  await seedProject();
  await createAgent(testDb.ports, "worker");
  const spec = await seedSpec();

  for (const actor of ["agent", "git"]) {
    await assert.rejects(
      moveIssue(testDb.ports, {
        key: spec.key,
        to: "in_progress",
        actor,
        agent: actor === "agent" ? "worker" : undefined,
      }),
      rejectsWithServiceCode("forbidden_transition"),
      `${actor} must not claim or move a spec`,
    );
  }

  const stored = await getIssue(testDb.ports, spec.key);
  assert.equal(stored.status, "todo");
  assert.equal(stored.claimedBy, null);
  assert.equal((await eventsFor(spec)).length, 1);
});

test("a spec cannot reach done while a direct child is unfinished", async () => {
  await seedProject();
  const spec = await seedSpec();
  await moveIssue(testDb.ports, { key: spec.key, to: "in_progress", actor: "human" });
  const child = await seedIssue({
    status: "todo",
    parent: spec.key,
    title: "Child",
  });

  await assert.rejects(
    moveIssue(testDb.ports, { key: spec.key, to: "done", actor: "human" }),
    (error: unknown) => {
      assert.ok(error instanceof ServiceError);
      assert.equal(error.code, "illegal_transition");
      assert.match(error.message, new RegExp(child.key));
      return true;
    },
  );

  await moveIssue(testDb.ports, { key: child.key, to: "in_progress", actor: "human" });
  await moveIssue(testDb.ports, { key: child.key, to: "in_review", actor: "human" });
  await moveIssue(testDb.ports, { key: child.key, to: "done", actor: "human" });
  const done = await moveIssue(testDb.ports, {
    key: spec.key,
    to: "done",
    actor: "human",
  });
  assert.equal(done.status, "done");
});

test("a child spec gates its parent until the child itself is done", async () => {
  await seedProject();
  const parent = await seedSpec({ title: "Parent spec" });
  await moveIssue(testDb.ports, { key: parent.key, to: "in_progress", actor: "human" });
  const child = await seedSpec({ parent: parent.key, title: "Child spec" });
  await moveIssue(testDb.ports, { key: child.key, to: "in_progress", actor: "human" });

  await assert.rejects(
    moveIssue(testDb.ports, { key: parent.key, to: "done", actor: "human" }),
    rejectsWithServiceCode("illegal_transition"),
  );

  await moveIssue(testDb.ports, { key: child.key, to: "done", actor: "human" });
  const done = await moveIssue(testDb.ports, {
    key: parent.key,
    to: "done",
    actor: "human",
  });
  assert.equal(done.status, "done");
});

test("a done spec rejects new children but a done regular issue accepts them", async () => {
  await seedProject();
  const spec = await seedSpec();
  await moveIssue(testDb.ports, { key: spec.key, to: "in_progress", actor: "human" });
  await moveIssue(testDb.ports, { key: spec.key, to: "done", actor: "human" });

  await assert.rejects(
    createIssue(testDb.ports, {
      project: "TAC",
      title: "Late child",
      parent: spec.key,
    }),
    (error: unknown) => {
      assert.ok(error instanceof ServiceError);
      assert.equal(error.code, "validation");
      assert.match(error.message, new RegExp(spec.key));
      return true;
    },
  );

  const regular = await seedIssue({ status: "todo", title: "Regular parent" });
  await moveIssue(testDb.ports, { key: regular.key, to: "in_progress", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "in_review", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "done", actor: "human" });
  const child = await seedIssue({ parent: regular.key, title: "Regular child" });
  assert.equal(child.parentKey, regular.key);
});

test("reopening a child of a done spec is rejected while a regular parent allows it", async () => {
  await seedProject();
  const spec = await seedSpec();
  await moveIssue(testDb.ports, { key: spec.key, to: "in_progress", actor: "human" });
  const child = await seedIssue({ status: "todo", parent: spec.key, title: "Child" });
  await moveIssue(testDb.ports, { key: child.key, to: "in_progress", actor: "human" });
  await moveIssue(testDb.ports, { key: child.key, to: "in_review", actor: "human" });
  await moveIssue(testDb.ports, { key: child.key, to: "done", actor: "human" });
  await moveIssue(testDb.ports, { key: spec.key, to: "done", actor: "human" });

  await assert.rejects(
    moveIssue(testDb.ports, { key: child.key, to: "todo", actor: "human" }),
    (error: unknown) => {
      assert.ok(error instanceof ServiceError);
      assert.equal(error.code, "illegal_transition");
      assert.match(error.message, new RegExp(spec.key));
      return true;
    },
  );

  const regular = await seedIssue({ status: "todo", title: "Regular parent" });
  await moveIssue(testDb.ports, { key: regular.key, to: "in_progress", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "in_review", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "done", actor: "human" });
  const regularChild = await seedIssue({
    status: "todo",
    parent: regular.key,
    title: "Regular child",
  });
  await moveIssue(testDb.ports, {
    key: regularChild.key,
    to: "in_progress",
    actor: "human",
  });
  await moveIssue(testDb.ports, { key: regularChild.key, to: "in_review", actor: "human" });
  await moveIssue(testDb.ports, { key: regularChild.key, to: "done", actor: "human" });
  const reopened = await moveIssue(testDb.ports, {
    key: regularChild.key,
    to: "todo",
    actor: "human",
  });
  assert.equal(reopened.status, "todo");
});

test("the ready queue excludes specs even when they are todo and unblocked", async () => {
  await seedProject();
  await createAgent(testDb.ports, "worker");
  const spec = await seedSpec();
  const regular = await seedIssue({ status: "todo", title: "Ready regular" });

  const ready = await listReady(testDb.ports, undefined, {
    actor: "agent",
    agent: "worker",
  });
  assert.deepEqual(
    ready.ready.map((issue) => issue.key),
    [regular.key],
  );

  const claimed = await claimNext(testDb.ports, {}, "worker");
  assert.equal(claimed.key, regular.key);
  assert.equal(claimed.isSpec, false);

  await moveIssue(testDb.ports, { key: regular.key, to: "in_review", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "done", actor: "human" });
  await assert.rejects(
    claimNext(testDb.ports, {}, "worker"),
    rejectsWithServiceCode("no_ready_issue"),
  );

  const stillReady = await listReady(testDb.ports, undefined, {
    actor: "agent",
    agent: "worker",
  });
  assert.deepEqual(stillReady.ready, []);
  assert.ok(spec.isSpec);
});

test("project progress and counts exclude specs from total and byStatus", async () => {
  await seedProject();
  const regular = await seedIssue({ title: "Counted" });
  await seedSpec({ title: "Uncounted spec" });

  const project = await getProject(testDb.ports, "TAC");
  assert.equal(project.progress.total, 1);
  assert.equal(project.progress.byStatus.backlog, 1);
  assert.equal(project.progress.byStatus.todo, 0);
  assert.equal(project.progress.done, 0);

  await moveIssue(testDb.ports, { key: regular.key, to: "todo", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "in_progress", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "in_review", actor: "human" });
  await moveIssue(testDb.ports, { key: regular.key, to: "done", actor: "human" });

  const finished = await getProject(testDb.ports, "TAC");
  assert.equal(finished.progress.total, 1);
  assert.equal(finished.progress.done, 1);
  assert.equal(finished.progress.byStatus.done, 1);
});

test("allowedTransitions exposes only the human spec graph to human readers", async () => {
  await seedProject();
  const spec = await seedSpec();

  const asHuman = await getIssue(testDb.ports, spec.key);
  assert.deepEqual(asHuman.allowedTransitions, ["in_progress"]);

  const asAgent = await getIssue(testDb.ports, spec.key, {
    actor: "agent",
    agent: "worker",
  });
  assert.deepEqual(asAgent.allowedTransitions, []);

  const timeline = await getIssueTimeline(testDb.ports, spec.key);
  assert.equal(timeline.issue.isSpec, true);
});
