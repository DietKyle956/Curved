import assert from "node:assert/strict";
import { after, before, beforeEach, test } from "node:test";

import { createSession, deleteSession } from "../src/application/sessions.ts";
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

// --- Sessions -------------------------------------------------------------

test("deleteSession removes the session row for a cookie value", async () => {
  const created = await createSession(testDb.ports, {
    method: "token",
    credentialId: null,
  });
  const tokenHash = testDb.ports.tokens.hash(created.cookieValue);

  const record = await testDb.ports.sessions.findByTokenHash(tokenHash);
  assert.notEqual(record, null);

  await deleteSession(testDb.ports, created.cookieValue);

  assert.equal(await testDb.ports.sessions.findByTokenHash(tokenHash), null);
});

test("deleteSession without a cookie value leaves an existing session untouched", async () => {
  const created = await createSession(testDb.ports, {
    method: "token",
    credentialId: null,
  });
  const tokenHash = testDb.ports.tokens.hash(created.cookieValue);

  await deleteSession(testDb.ports, undefined);

  const record = await testDb.ports.sessions.findByTokenHash(tokenHash);
  assert.notEqual(record, null);
});
