import assert from "node:assert/strict";
import { after, before, beforeEach, test } from "node:test";
import { ServiceError, type ErrorCode } from "../src/domain/errors.ts";
import { createAgent } from "../src/application/agents.ts";
import {
  createFeature,
  listFeatures,
  moveFeature,
} from "../src/application/features.ts";
import { createIssue } from "../src/application/issues.ts";
import { createProject } from "../src/application/projects.ts";
import { claimNext } from "../src/application/queue.ts";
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

function rejectsWithMessage(
  code: ErrorCode,
  message: string,
): (error: unknown) => boolean {
  return (error: unknown) => {
    assert.ok(error instanceof ServiceError, `expected ServiceError, got ${String(error)}`);
    assert.equal(error.code, code);
    assert.equal(error.message, message);
    return true;
  };
}

async function seedProject(key = "TAC"): Promise<void> {
  await createProject(testDb.ports, { key, name: "Tactics" });
}

test("createFeature by a human starts the numbered list at F1 planned", async () => {
  await seedProject();

  const feature = await createFeature(testDb.ports, {
    project: "TAC",
    title: "  Dark mode  ",
  });

  assert.equal(feature.projectKey, "TAC");
  assert.equal(feature.number, 1);
  assert.equal(feature.title, "Dark mode");
  assert.equal(feature.description, "");
  assert.equal(feature.status, "planned");
  assert.deepEqual(feature.allowedTransitions, ["in_progress"]);
  assert.equal(new Date(feature.createdAt).toISOString(), feature.createdAt);
  assert.equal(new Date(feature.updatedAt).toISOString(), feature.updatedAt);
});

test("createFeature by an agent appends the next number and keeps the description", async () => {
  await seedProject();
  await createFeature(testDb.ports, { project: "TAC", title: "First" });
  await createAgent(testDb.ports, "worker");

  const feature = await createFeature(testDb.ports, {
    project: "TAC",
    title: "Second",
    description: "Plain text\nwith a line break",
    actor: "agent",
    agent: "worker",
  });

  assert.equal(feature.number, 2);
  assert.equal(feature.status, "planned");
  assert.equal(feature.description, "Plain text\nwith a line break");
  assert.deepEqual(feature.allowedTransitions, ["in_progress"]);
});

test("createFeature refuses the git and system actors without writing a row", async () => {
  await seedProject();

  for (const actor of ["git", "system"]) {
    await assert.rejects(
      createFeature(testDb.ports, {
        project: "TAC",
        title: "Not allowed",
        actor,
      }),
      rejectsWithMessage(
        "forbidden_transition",
        `actor "${actor}" may not create features in project "TAC"`,
      ),
    );
  }

  assert.deepEqual(await listFeatures(testDb.ports, { project: "TAC" }), []);
});

test("createFeature reports an unknown project as not found", async () => {
  await assert.rejects(
    createFeature(testDb.ports, { project: "NOPE", title: "Orphan" }),
    rejectsWithMessage("not_found", 'project "NOPE" not found'),
  );
});

test("listFeatures returns number order, filters by status, and needs no actor", async () => {
  await seedProject();
  await createFeature(testDb.ports, { project: "TAC", title: "Planned" });
  await createFeature(testDb.ports, { project: "TAC", title: "Moving" });
  await createFeature(testDb.ports, { project: "TAC", title: "Finished" });

  await moveFeature(testDb.ports, { project: "TAC", number: 2, status: "in_progress" });
  await moveFeature(testDb.ports, { project: "TAC", number: 3, status: "in_progress" });
  await moveFeature(testDb.ports, { project: "TAC", number: 3, status: "done" });

  const all = await listFeatures(testDb.ports, { project: "TAC" });
  assert.deepEqual(
    all.map((feature) => feature.number),
    [1, 2, 3],
  );
  assert.deepEqual(
    all.map((feature) => feature.status),
    ["planned", "in_progress", "done"],
  );

  const planned = await listFeatures(testDb.ports, { project: "TAC", status: "planned" });
  assert.deepEqual(
    planned.map((feature) => feature.number),
    [1],
  );

  const inProgress = await listFeatures(testDb.ports, {
    project: "TAC",
    status: "in_progress",
  });
  assert.deepEqual(
    inProgress.map((feature) => feature.number),
    [2],
  );

  const done = await listFeatures(testDb.ports, { project: "TAC", status: "done" });
  assert.deepEqual(
    done.map((feature) => feature.number),
    [3],
  );
});

test("listFeatures reports an unknown project as not found", async () => {
  await assert.rejects(
    listFeatures(testDb.ports, { project: "NOPE" }),
    rejectsWithMessage("not_found", 'project "NOPE" not found'),
  );
});

test("moveFeature takes every legal edge and returns the new status and successors", async () => {
  await seedProject();
  await createFeature(testDb.ports, { project: "TAC", title: "Journey" });

  const started = await moveFeature(testDb.ports, {
    project: "TAC",
    number: 1,
    status: "in_progress",
  });
  assert.equal(started.status, "in_progress");
  assert.deepEqual(started.allowedTransitions, ["planned", "done"]);

  const reopened = await moveFeature(testDb.ports, {
    project: "TAC",
    number: 1,
    status: "planned",
  });
  assert.equal(reopened.status, "planned");
  assert.deepEqual(reopened.allowedTransitions, ["in_progress"]);

  await moveFeature(testDb.ports, { project: "TAC", number: 1, status: "in_progress" });
  const finished = await moveFeature(testDb.ports, {
    project: "TAC",
    number: 1,
    status: "done",
  });
  assert.equal(finished.status, "done");
  assert.deepEqual(finished.allowedTransitions, ["in_progress"]);

  const restarted = await moveFeature(testDb.ports, {
    project: "TAC",
    number: 1,
    status: "in_progress",
  });
  assert.equal(restarted.status, "in_progress");
  assert.deepEqual(restarted.allowedTransitions, ["planned", "done"]);
});

test("moveFeature rejects planned to done and done to planned as illegal transitions", async () => {
  await seedProject();
  await createFeature(testDb.ports, { project: "TAC", title: "Guard" });

  await assert.rejects(
    moveFeature(testDb.ports, { project: "TAC", number: 1, status: "done" }),
    rejectsWithMessage(
      "illegal_transition",
      'feature F1 cannot move from "planned" to "done"',
    ),
  );

  await moveFeature(testDb.ports, { project: "TAC", number: 1, status: "in_progress" });
  await moveFeature(testDb.ports, { project: "TAC", number: 1, status: "done" });

  await assert.rejects(
    moveFeature(testDb.ports, { project: "TAC", number: 1, status: "planned" }),
    rejectsWithMessage(
      "illegal_transition",
      'feature F1 cannot move from "done" to "planned"',
    ),
  );
});

test("moveFeature is human only and names the refused actor", async () => {
  await seedProject();
  await createFeature(testDb.ports, { project: "TAC", title: "Human move" });

  for (const actor of ["agent", "git", "system"]) {
    await assert.rejects(
      moveFeature(testDb.ports, {
        project: "TAC",
        number: 1,
        status: "in_progress",
        actor,
        ...(actor === "agent" ? { agent: "worker" } : {}),
      }),
      rejectsWithMessage("forbidden_transition", `actor "${actor}" may not move features`),
    );
  }

  const [feature] = await listFeatures(testDb.ports, { project: "TAC" });
  assert.equal(feature?.status, "planned");
});

test("moveFeature reports an unknown project or feature number as not found", async () => {
  await seedProject();
  await createFeature(testDb.ports, { project: "TAC", title: "Only one" });

  await assert.rejects(
    moveFeature(testDb.ports, { project: "NOPE", number: 1, status: "in_progress" }),
    rejectsWithMessage("not_found", 'feature F1 not found in project "NOPE"'),
  );
  await assert.rejects(
    moveFeature(testDb.ports, { project: "TAC", number: 99, status: "in_progress" }),
    rejectsWithMessage("not_found", 'feature F99 not found in project "TAC"'),
  );
});

test("feature titles, statuses, and numbers are validated", async () => {
  await seedProject();
  await createFeature(testDb.ports, { project: "TAC", title: "Valid" });

  await assert.rejects(
    createFeature(testDb.ports, { project: "TAC", title: "   " }),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    createFeature(testDb.ports, { project: "TAC", title: "x".repeat(201) }),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    listFeatures(testDb.ports, { project: "TAC", status: "archived" }),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    moveFeature(testDb.ports, { project: "TAC", number: 1, status: "archived" }),
    rejectsWithServiceCode("validation"),
  );

  for (const number of [0, -1, 1.5]) {
    await assert.rejects(
      moveFeature(testDb.ports, { project: "TAC", number, status: "in_progress" }),
      rejectsWithServiceCode("validation"),
      `expected feature number ${number} to be rejected`,
    );
  }
});

test("an agent holding an active issue claim can still create a feature", async () => {
  await seedProject();
  await createAgent(testDb.ports, "worker");
  await createIssue(testDb.ports, {
    project: "TAC",
    title: "Claimed work",
    status: "todo",
  });
  const claimed = await claimNext(testDb.ports, { project: "TAC" }, "worker");
  assert.equal(claimed.status, "in_progress");

  const feature = await createFeature(testDb.ports, {
    project: "TAC",
    title: "Planned while claimed",
    actor: "agent",
    agent: "worker",
  });

  assert.equal(feature.number, 1);
  assert.equal(feature.status, "planned");
});
