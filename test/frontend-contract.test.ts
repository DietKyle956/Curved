import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

import {
  ACTOR_TYPES,
  EVENT_KINDS,
  FEATURE_STATUSES,
  PRIORITIES,
  PROJECT_KEY_PATTERN,
  PROJECT_STATUSES,
  STATUSES,
} from "../web/src/domain/contract.generated.ts";

interface PriorityFixture {
  numeric: boolean;
  values: number[];
}

interface ContractFixture {
  statuses: string[];
  projectStatuses: string[];
  featureStatuses: string[];
  eventKinds: string[];
  actorTypes: string[];
  projectKeyPattern: string;
  validProjectKeys: string[];
  invalidProjectKeys: string[];
  priority: PriorityFixture;
}

const fixture: ContractFixture = JSON.parse(
  readFileSync(
    join(import.meta.dirname, "..", "web/src/domain/contract.fixtures.json"),
    "utf8",
  ),
);

test("generated arrays match the fixture in order", () => {
  assert.deepEqual([...STATUSES], fixture.statuses);
  assert.deepEqual([...PROJECT_STATUSES], fixture.projectStatuses);
  assert.deepEqual([...FEATURE_STATUSES], fixture.featureStatuses);
  assert.deepEqual([...EVENT_KINDS], fixture.eventKinds);
  assert.deepEqual([...ACTOR_TYPES], fixture.actorTypes);
  assert.deepEqual([...PRIORITIES], fixture.priority.values);
  assert.equal(fixture.priority.numeric, true);
});

test("generated project-key pattern matches the fixture", () => {
  assert.equal(PROJECT_KEY_PATTERN.source, fixture.projectKeyPattern);
});

test("the project-key pattern accepts every valid fixture key", () => {
  for (const key of fixture.validProjectKeys) {
    assert.equal(
      PROJECT_KEY_PATTERN.test(key),
      true,
      `expected ${JSON.stringify(key)} to match`,
    );
  }
});

test("the project-key pattern rejects every invalid fixture key", () => {
  for (const key of fixture.invalidProjectKeys) {
    assert.equal(
      PROJECT_KEY_PATTERN.test(key),
      false,
      `expected ${JSON.stringify(key)} to be rejected`,
    );
  }
});
