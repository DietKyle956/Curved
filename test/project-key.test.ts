import assert from "node:assert/strict";
import { test } from "node:test";

import { isProjectKey } from "../web/src/domain/project-key.ts";

test("rejects keys shorter than two characters", () => {
  assert.equal(isProjectKey("A"), false);
});

test("rejects keys longer than ten characters", () => {
  assert.equal(isProjectKey("abcdefghijk"), false);
});

test("rejects empty and non-letter-leading keys", () => {
  assert.equal(isProjectKey(""), false);
  assert.equal(isProjectKey("1AC"), false);
});

test("accepts valid project keys", () => {
  assert.equal(isProjectKey("tac"), true);
  assert.equal(isProjectKey("CRV"), true);
  assert.equal(isProjectKey("TAC9"), true);
  assert.equal(isProjectKey("ABCDEFGHIJ"), true);
});
