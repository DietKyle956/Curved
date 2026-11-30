import assert from "node:assert/strict";
import { test } from "node:test";
import { ServiceError } from "../src/domain/errors.ts";
import {
  DEFAULT_FEATURE_STATUS,
  FEATURE_STATUSES,
  FEATURE_TRANSITIONS,
  allowedFeatureTransitions,
  isFeatureStatus,
  isLegalFeatureTransition,
} from "../src/domain/features.ts";
import type { FeatureStatus } from "../src/domain/features.ts";
import {
  FEATURE_DESCRIPTION_MAX_LENGTH,
  FEATURE_TITLE_MAX_LENGTH,
  validateFeatureDescription,
  validateFeatureNumber,
  validateFeatureStatus,
  validateFeatureTitle,
} from "../src/domain/validation.ts";
import type { Feature } from "../src/domain/types.ts";

// The transition contract from CRV-14, written independently of the module
// under test so a drift in FEATURE_TRANSITIONS fails these assertions.
const LEGAL: Record<FeatureStatus, FeatureStatus[]> = {
  planned: ["in_progress"],
  in_progress: ["planned", "done"],
  done: ["in_progress"],
};

function rejectsValidation(
  message: string,
): (error: unknown) => boolean {
  return (error: unknown) => {
    assert.ok(
      error instanceof ServiceError,
      `expected ServiceError, got ${String(error)}`,
    );
    assert.equal(error.code, "validation");
    assert.equal(error.message, message);
    return true;
  };
}

test("feature statuses are exactly planned, in_progress, done with planned as the default", () => {
  assert.deepEqual(FEATURE_STATUSES, ["planned", "in_progress", "done"]);
  assert.equal(DEFAULT_FEATURE_STATUS, "planned");
  assert.deepEqual(Object.keys(FEATURE_TRANSITIONS).sort(), [
    "done",
    "in_progress",
    "planned",
  ]);
});

test("every planned, in_progress, done edge is legal and every other edge is not", () => {
  for (const from of FEATURE_STATUSES) {
    assert.deepEqual(allowedFeatureTransitions(from), LEGAL[from]);
    for (const to of FEATURE_STATUSES) {
      assert.equal(
        isLegalFeatureTransition(from, to),
        LEGAL[from].includes(to),
        `edge ${from} -> ${to}`,
      );
    }
  }

  assert.equal(isLegalFeatureTransition("planned", "in_progress"), true);
  assert.equal(isLegalFeatureTransition("in_progress", "planned"), true);
  assert.equal(isLegalFeatureTransition("in_progress", "done"), true);
  assert.equal(isLegalFeatureTransition("done", "in_progress"), true);

  assert.equal(isLegalFeatureTransition("planned", "done"), false);
  assert.equal(isLegalFeatureTransition("done", "planned"), false);
  assert.equal(isLegalFeatureTransition("planned", "planned"), false);
  assert.equal(isLegalFeatureTransition("in_progress", "in_progress"), false);
  assert.equal(isLegalFeatureTransition("done", "done"), false);
});

test("isFeatureStatus accepts only the three contract statuses", () => {
  for (const status of FEATURE_STATUSES) {
    assert.equal(isFeatureStatus(status), true);
  }
  assert.equal(isFeatureStatus("backlog"), false);
  assert.equal(isFeatureStatus("Planned"), false);
  assert.equal(isFeatureStatus(""), false);
});

test("validateFeatureStatus accepts the three names and rejects anything else", () => {
  for (const status of FEATURE_STATUSES) {
    assert.equal(validateFeatureStatus(status), status);
  }
  for (const bad of ["backlog", "pending", "Planned"]) {
    assert.throws(
      () => validateFeatureStatus(bad),
      rejectsValidation(
        `feature status "${bad}" must be one of: planned, in_progress, done`,
      ),
    );
  }
});

test("validateFeatureTitle trims and enforces the 200 character boundary", () => {
  assert.equal(validateFeatureTitle("  Ship it  "), "Ship it");

  const atLimit = "a".repeat(FEATURE_TITLE_MAX_LENGTH);
  assert.equal(validateFeatureTitle(atLimit), atLimit);
  assert.equal(
    validateFeatureTitle(`  ${atLimit}  `),
    atLimit,
    "padding is trimmed before the boundary check",
  );

  assert.throws(
    () => validateFeatureTitle(""),
    rejectsValidation("feature title must not be empty"),
  );
  assert.throws(
    () => validateFeatureTitle("   "),
    rejectsValidation("feature title must not be empty"),
  );
  assert.throws(
    () => validateFeatureTitle("a".repeat(FEATURE_TITLE_MAX_LENGTH + 1)),
    rejectsValidation(
      `feature title must be at most 200 characters, got 201`,
    ),
  );
});

test("validateFeatureDescription allows empty, preserves text, and bounds length", () => {
  assert.equal(validateFeatureDescription(""), "");

  const spaced = "  line one\nline two  ";
  assert.equal(validateFeatureDescription(spaced), spaced);

  const atLimit = "b".repeat(FEATURE_DESCRIPTION_MAX_LENGTH);
  assert.equal(validateFeatureDescription(atLimit), atLimit);

  assert.throws(
    () => validateFeatureDescription("b".repeat(FEATURE_DESCRIPTION_MAX_LENGTH + 1)),
    rejectsValidation(
      `feature description must be at most 20000 characters, got 20001`,
    ),
  );
});

test("validateFeatureNumber accepts positive integers only", () => {
  assert.equal(validateFeatureNumber(1), 1);
  assert.equal(validateFeatureNumber(42), 42);

  for (const bad of [0, -1, 1.5]) {
    assert.throws(
      () => validateFeatureNumber(bad),
      rejectsValidation(
        `feature number must be a positive integer, got "${bad}"`,
      ),
    );
  }

  assert.throws(
    () => validateFeatureNumber(Number.MAX_SAFE_INTEGER + 1),
    rejectsValidation(
      `feature number must be a positive integer, got "${
        Number.MAX_SAFE_INTEGER + 1
      }"`,
    ),
  );
});

test("Feature carries the contract fields for every status", () => {
  const byStatus: Record<FeatureStatus, Feature> = {
    planned: {
      id: 1,
      projectId: 7,
      projectKey: "CRV",
      number: 1,
      title: "Ship it",
      description: "Notes",
      status: "planned",
      allowedTransitions: [...allowedFeatureTransitions("planned")],
      createdAt: "2026-01-01T00:00:00.000Z",
      updatedAt: "2026-01-01T00:00:00.000Z",
    },
    in_progress: {
      id: 2,
      projectId: 7,
      projectKey: "CRV",
      number: 2,
      title: "Build it",
      description: "",
      status: "in_progress",
      allowedTransitions: [...allowedFeatureTransitions("in_progress")],
      createdAt: "2026-01-01T00:00:00.000Z",
      updatedAt: "2026-01-01T00:00:00.000Z",
    },
    done: {
      id: 3,
      projectId: 7,
      projectKey: "CRV",
      number: 3,
      title: "Prove it",
      description: "Done means done",
      status: "done",
      allowedTransitions: [...allowedFeatureTransitions("done")],
      createdAt: "2026-01-01T00:00:00.000Z",
      updatedAt: "2026-01-01T00:00:00.000Z",
    },
  };

  assert.deepEqual(
    FEATURE_STATUSES.map((status) => byStatus[status].allowedTransitions),
    [LEGAL.planned, LEGAL.in_progress, LEGAL.done],
  );
  assert.equal(byStatus.planned.status, DEFAULT_FEATURE_STATUS);
});
