import assert from "node:assert/strict";
import { after, before, beforeEach, test } from "node:test";
import pg from "pg";
import { createProject, deleteProject } from "../src/application/projects.ts";
import { pgErrorCode } from "../src/adapters/postgres/pool.ts";
import type { FeatureRecord } from "../src/application/ports.ts";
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

async function seedProject(key: string): Promise<number> {
  const project = await createProject(testDb.ports, { key, name: `Project ${key}` });
  return project.id;
}

async function createFeature(
  projectKey: string,
  title: string,
  description = "",
): Promise<FeatureRecord> {
  const feature = await testDb.ports.transaction((tx) =>
    tx.features.create({ projectKey, title, description }),
  );
  assert.ok(feature, `feature "${title}" was not created`);
  return feature;
}

async function projectIdOf(key: string): Promise<number> {
  const row = await testDb.db.one<{ id: number }>(
    "select id from projects where key = $1",
    [key],
  );
  assert.ok(row, `project "${key}" is missing`);
  return row.id;
}

test("create numbers features from 1 per project, independently", async () => {
  await seedProject("ALP");
  await seedProject("BET");

  const alphaFirst = await createFeature("ALP", "First alpha", "Body");
  const alphaSecond = await createFeature("ALP", "Second alpha");
  const betaFirst = await createFeature("BET", "First beta");

  assert.deepEqual(
    [alphaFirst.number, alphaSecond.number, betaFirst.number],
    [1, 2, 1],
  );
  assert.deepEqual(
    [alphaFirst.projectKey, alphaSecond.projectKey, betaFirst.projectKey],
    ["ALP", "ALP", "BET"],
  );
  assert.equal(alphaFirst.projectId, await projectIdOf("ALP"));
  assert.equal(betaFirst.projectId, await projectIdOf("BET"));
  assert.equal(alphaFirst.status, "planned");
  assert.equal(alphaFirst.title, "First alpha");
  assert.equal(alphaFirst.description, "Body");
  assert.equal(alphaSecond.description, "");
  assert.ok(alphaFirst.createdAt instanceof Date);
  assert.ok(alphaFirst.updatedAt instanceof Date);
});

test("concurrent creates receive distinct numbers", async () => {
  await seedProject("CON");

  const features = await Promise.all(
    Array.from({ length: 5 }, (_, index) =>
      createFeature("CON", `Concurrent ${index + 1}`),
    ),
  );

  const numbers = features.map((feature) => feature.number).sort((a, b) => a - b);
  assert.deepEqual(numbers, [1, 2, 3, 4, 5]);
  assert.equal(new Set(features.map((feature) => feature.id)).size, 5);
});

test("list returns features ascending by number and filters by status", async () => {
  await seedProject("LST");
  const first = await createFeature("LST", "Planned one");
  const second = await createFeature("LST", "Moving two");
  const third = await createFeature("LST", "Planned three");

  await testDb.ports.transaction((tx) =>
    tx.features.updateStatus({ id: second.id, status: "in_progress" }),
  );

  const all = await testDb.ports.features.list({ projectKey: "LST" });
  assert.deepEqual(
    all.map((feature) => feature.number),
    [1, 2, 3],
  );
  assert.deepEqual(
    all.map((feature) => feature.title),
    ["Planned one", "Moving two", "Planned three"],
  );

  const inProgress = await testDb.ports.features.list({
    projectKey: "LST",
    status: "in_progress",
  });
  assert.deepEqual(
    inProgress.map((feature) => feature.id),
    [second.id],
  );
  assert.equal(inProgress[0]?.status, "in_progress");

  const done = await testDb.ports.features.list({
    projectKey: "LST",
    status: "done",
  });
  assert.deepEqual(done, []);
  assert.ok(first.id < third.id);
});

test("lockByNumber returns null for unknown rows and the id plus status otherwise", async () => {
  await seedProject("LCK");
  const feature = await createFeature("LCK", "Lockable");

  const missingNumber = await testDb.ports.transaction((tx) =>
    tx.features.lockByNumber({ projectKey: "LCK", number: 99 }),
  );
  assert.equal(missingNumber, null);

  const missingProject = await testDb.ports.transaction((tx) =>
    tx.features.lockByNumber({ projectKey: "NOPE", number: 1 }),
  );
  assert.equal(missingProject, null);

  const locked = await testDb.ports.transaction((tx) =>
    tx.features.lockByNumber({ projectKey: "LCK", number: 1 }),
  );
  assert.deepEqual(locked, { id: feature.id, status: "planned" });

  await testDb.ports.transaction((tx) =>
    tx.features.updateStatus({ id: feature.id, status: "in_progress" }),
  );
  const relocked = await testDb.ports.transaction((tx) =>
    tx.features.lockByNumber({ projectKey: "LCK", number: 1 }),
  );
  assert.deepEqual(relocked, { id: feature.id, status: "in_progress" });
});

test("updateStatus returns the updated row and bumps updated_at", async () => {
  await seedProject("UPD");
  const feature = await createFeature("UPD", "Updatable");

  const updated = await testDb.ports.transaction((tx) =>
    tx.features.updateStatus({ id: feature.id, status: "in_progress" }),
  );

  assert.equal(updated.id, feature.id);
  assert.equal(updated.status, "in_progress");
  assert.equal(updated.title, "Updatable");
  assert.equal(updated.number, feature.number);
  assert.equal(updated.createdAt.getTime(), feature.createdAt.getTime());
  assert.ok(
    updated.updatedAt.getTime() > feature.updatedAt.getTime(),
    "updated_at should move forward",
  );

  await assert.rejects(
    testDb.ports.transaction((tx) =>
      tx.features.updateStatus({ id: 987654, status: "done" }),
    ),
    (error: unknown) => error instanceof Error,
  );
});

test("the database rejects rows outside the feature contract", async () => {
  await seedProject("CON");
  const projectId = await projectIdOf("CON");

  const insert = `insert into project_features (project_id, number, title, description, status)
                  values ($1, $2, $3, $4, $5)`;

  const cases: Array<{ label: string; values: unknown[]; code: string }> = [
    { label: "unknown status", values: [projectId, 1, "Title", "", "blocked"], code: "23514" },
    { label: "blank title", values: [projectId, 1, "   ", "", "planned"], code: "23514" },
    { label: "201-character title", values: [projectId, 1, "x".repeat(201), "", "planned"], code: "23514" },
    { label: "20001-character description", values: [projectId, 1, "Title", "x".repeat(20001), "planned"], code: "23514" },
    { label: "number zero", values: [projectId, 0, "Title", "", "planned"], code: "23514" },
  ];

  for (const entry of cases) {
    await assert.rejects(
      testDb.db.query(insert, entry.values),
      (error: unknown) => pgErrorCode(error) === entry.code,
      `expected the database to reject ${entry.label}`,
    );
  }

  await testDb.db.query(insert, [projectId, 1, "Title", "", "planned"]);
  await assert.rejects(
    testDb.db.query(insert, [projectId, 1, "Duplicate", "", "planned"]),
    (error: unknown) => pgErrorCode(error) === "23505",
    "expected the database to reject a duplicate project number",
  );

  const rows = await testDb.db.query<{ count: number }>(
    "select count(*)::int as count from project_features where project_id = $1",
    [projectId],
  );
  assert.equal(rows[0]?.count, 1);
});

test("deleting a project removes its features", async () => {
  await seedProject("DEL");
  await createFeature("DEL", "Doomed");
  await createFeature("DEL", "Also doomed");

  await deleteProject(testDb.ports, {
    key: "DEL",
    confirmKey: "DEL",
    actor: "human",
  });

  const rows = await testDb.db.query<{ count: number }>(
    "select count(*)::int as count from project_features",
  );
  assert.equal(rows[0]?.count, 0);
});

test("inserts and status updates publish the project id on issues_changed", async () => {
  const projectId = await seedProject("NTF");

  const client = new pg.Client({ connectionString: testDb.databaseUrl });
  await client.connect();
  const notifications = recordNotifications(client);

  try {
    await client.query("LISTEN issues_changed");

    const feature = await createFeature("NTF", "Notifying");
    await notifications.waitForCount(1);
    assert.deepEqual(notifications.payloads, [String(projectId)]);

    await testDb.ports.transaction((tx) =>
      tx.features.updateStatus({ id: feature.id, status: "in_progress" }),
    );
    await notifications.waitForCount(2);
    assert.deepEqual(notifications.payloads, [String(projectId), String(projectId)]);
  } finally {
    await client.end();
  }
});

interface NotificationRecorder {
  payloads: string[];
  /** Resolves when at least `count` notifications have arrived. */
  waitForCount(count: number): Promise<void>;
}

function recordNotifications(client: pg.Client): NotificationRecorder {
  const payloads: string[] = [];
  const waiters = new Set<() => void>();

  client.on("notification", (message) => {
    if (message.channel !== "issues_changed") {
      return;
    }
    payloads.push(message.payload ?? "");
    for (const wake of [...waiters]) {
      wake();
    }
  });

  return {
    payloads,
    waitForCount(count: number): Promise<void> {
      if (payloads.length >= count) {
        return Promise.resolve();
      }
      const { promise, resolve, reject } = Promise.withResolvers<void>();
      const timer = setTimeout(() => {
        waiters.delete(wake);
        reject(
          new Error(
            `timed out waiting for ${count} notifications, got ${payloads.length}`,
          ),
        );
      }, 3000);
      function wake(): void {
        clearTimeout(timer);
        waiters.delete(wake);
        resolve();
      }
      waiters.add(wake);
      return promise;
    },
  };
}
