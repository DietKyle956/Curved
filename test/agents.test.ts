import assert from "node:assert/strict";
import { after, before, beforeEach, test } from "node:test";
import { pgErrorCode, pgErrorConstraint } from "../src/adapters/postgres/pool.ts";
import { ServiceError, type ErrorCode } from "../src/domain/errors.ts";
import {
  authenticateAgent,
  createAgent,
  ensureAgentExists,
} from "../src/application/agents.ts";
import { blockIssue } from "../src/application/blocking.ts";
import { commentOnIssue } from "../src/application/comments.ts";
import {
  createIssue,
  getIssue,
  moveIssue,
} from "../src/application/issues.ts";
import type { Issue, IssueEvent } from "../src/domain/types.ts";
import { createTokenCodec } from "../src/adapters/token-codec.ts";
import { createProject, updateProject } from "../src/application/projects.ts";
import {
  claimNext,
  listReady,
  releaseClaim,
  submitForReview,
} from "../src/application/queue.ts";
import type { Status } from "../src/domain/status.ts";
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
    assert.ok(
      error instanceof ServiceError,
      `expected ServiceError, got ${String(error)}`,
    );
    assert.equal(error.code, code);
    return true;
  };
}

async function seedProject(key = "TAC"): Promise<void> {
  await createProject(testDb.ports, { key, name: key });
}

interface SeedIssueOptions {
  project?: string;
  title?: string;
  status?: Status;
  priority?: number;
}

async function seedIssue(options: SeedIssueOptions = {}): Promise<Issue> {
  return createIssue(testDb.ports, {
    project: options.project ?? "TAC",
    title: options.title ?? "Queue issue",
    status: options.status ?? "todo",
    priority: options.priority ?? 3,
  });
}

async function seedAgent(name: string): Promise<void> {
  await createAgent(testDb.ports, name);
}

function withKind(events: IssueEvent[], kind: IssueEvent["kind"]): IssueEvent[] {
  return events.filter((event) => event.kind === kind);
}

async function claimEventCount(): Promise<number> {
  const row = await testDb.db.one<{ count: number }>(
    `select count(*)::int as count from issue_events where kind = 'claim'`,
  );
  assert.ok(row, "claim count query returned no row");
  return row.count;
}

async function activeClaims(agent: string): Promise<string[]> {
  const rows = await testDb.db.query<{ key: string }>(
    `select key
     from issues
     where claimed_by = $1 and status in ('in_progress', 'in_review')
     order by key asc`,
    [agent],
  );
  return rows.map((row) => row.key);
}

function fulfilledValues<T>(
  results: PromiseSettledResult<T>[],
): T[] {
  return results
    .filter((result): result is PromiseFulfilledResult<T> => result.status === "fulfilled")
    .map((result) => result.value);
}

function rejectedReasons(
  results: PromiseSettledResult<unknown>[],
): unknown[] {
  return results
    .filter((result): result is PromiseRejectedResult => result.status === "rejected")
    .map((result) => result.reason);
}

// --- Agent identity and tokens -------------------------------------------

test("createAgent mints a prefixed token, stores only its hash, and authenticates", async () => {
  const created = await createAgent(testDb.ports, "  alpha  ");

  assert.match(created.token, /^crv_[A-Za-z0-9_-]{32}$/);
  assert.equal(created.agent.name, "alpha");

  const row = await testDb.db.one<{ token_hash: string }>(
    `select token_hash from agents where name = $1`,
    ["alpha"],
  );
  assert.ok(row, "created agent row is missing");
  assert.equal(row.token_hash, createTokenCodec().hash(created.token));
  assert.match(row.token_hash, /^[0-9a-f]{64}$/);
  assert.notEqual(row.token_hash, created.token);

  const authenticated = await authenticateAgent(testDb.ports, created.token);
  assert.equal(authenticated.id, created.agent.id);
  assert.equal(authenticated.name, "alpha");
  assert.equal(authenticated.createdAt, created.agent.createdAt);
});

test("createAgent rejects duplicate names and invalid names", async () => {
  await createAgent(testDb.ports, "alpha");

  await assert.rejects(
    createAgent(testDb.ports, "alpha"),
    rejectsWithServiceCode("duplicate"),
  );
  await assert.rejects(
    createAgent(testDb.ports, "  alpha  "),
    rejectsWithServiceCode("duplicate"),
  );

  for (const name of ["", "   ", "\t\n", "x".repeat(101)]) {
    await assert.rejects(
      createAgent(testDb.ports, name),
      rejectsWithServiceCode("validation"),
      JSON.stringify(name),
    );
  }

  const row = await testDb.db.one<{ count: number }>(
    "select count(*)::int as count from agents",
  );
  assert.ok(row, "agent count query returned no row");
  assert.equal(row.count, 1);
});

test("authenticateAgent rejects blank and unknown tokens and ensureAgentExists distinguishes names", async () => {
  await seedAgent("alpha");

  for (const token of ["", "   ", "\t\n"]) {
    await assert.rejects(
      authenticateAgent(testDb.ports, token),
      rejectsWithServiceCode("not_authenticated"),
      JSON.stringify(token),
    );
  }
  await assert.rejects(
    authenticateAgent(testDb.ports, `crv_${"a".repeat(32)}`),
    rejectsWithServiceCode("not_authenticated"),
  );

  await ensureAgentExists(testDb.ports, "alpha");
  await assert.rejects(
    ensureAgentExists(testDb.ports, "ghost"),
    rejectsWithServiceCode("not_found"),
  );
});

// --- Ready queue ----------------------------------------------------------

test("listReady returns only unblocked todo issues ordered by priority then number", async () => {
  await seedProject("TAC");

  const lowPriority = await seedIssue({ priority: 3 });
  const firstHigh = await seedIssue({ priority: 1 });
  const secondHigh = await seedIssue({ priority: 1 });
  const medium = await seedIssue({ priority: 2 });
  const blocked = await seedIssue({ priority: 1 });
  await seedIssue({ status: "backlog", priority: 1 });
  await seedIssue({ status: "in_progress", priority: 1 });

  await testDb.db.query(
    `update issues set blocked_reason = 'waiting on design' where id = $1`,
    [blocked.id],
  );

  const queue = await listReady(testDb.ports);

  assert.deepEqual(
    queue.ready.map((issue) => issue.key),
    [firstHigh.key, secondHigh.key, medium.key, lowPriority.key],
  );
  for (const issue of queue.ready) {
    assert.equal(issue.status, "todo");
    assert.equal(issue.blockedReason, null);
  }
  assert.deepEqual(queue.busy, []);
});

test("listReady filters by project and rejects an unknown project", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  const tactics = await seedIssue({ project: "TAC" });
  const operations = await seedIssue({ project: "OPS" });

  const filtered = await listReady(testDb.ports, { project: "OPS" });
  assert.deepEqual(
    filtered.ready.map((issue) => issue.key),
    [operations.key],
  );

  const all = await listReady(testDb.ports);
  assert.deepEqual(
    all.ready.map((issue) => issue.key),
    [operations.key, tactics.key],
  );

  await assert.rejects(
    listReady(testDb.ports, { project: "ZZZ" }),
    rejectsWithServiceCode("not_found"),
  );
});

test("listReady rejects a malformed project key before the lookup", async () => {
  await assert.rejects(
    listReady(testDb.ports, { project: "tac" }),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    listReady(testDb.ports, { project: "ZZZ" }),
    rejectsWithServiceCode("not_found"),
  );
});

test("claimNext validates the project key before the lookup", async () => {
  await seedAgent("alpha");

  await assert.rejects(
    claimNext(testDb.ports, { project: "tac" }, "alpha"),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    claimNext(testDb.ports, { project: "ZZZ" }, "alpha"),
    rejectsWithServiceCode("not_found"),
  );
});

test("listReady and claimNext ignore issues in archived projects", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  const archivedIssue = await seedIssue({
    project: "OPS",
    title: "Archived probe",
    priority: 1,
  });
  const liveIssue = await seedIssue({
    project: "TAC",
    title: "Live probe",
    priority: 3,
  });
  await updateProject(testDb.ports, { key: "OPS", archived: true });
  await seedAgent("alpha");

  const all = await listReady(testDb.ports);
  assert.deepEqual(
    all.ready.map((issue) => issue.key),
    [liveIssue.key],
  );

  const filtered = await listReady(testDb.ports, { project: "OPS" });
  assert.deepEqual(filtered.ready, []);

  await assert.rejects(
    claimNext(testDb.ports, { project: "OPS" }, "alpha"),
    rejectsWithServiceCode("no_ready_issue"),
  );

  const claimed = await claimNext(testDb.ports, {}, "alpha");
  assert.equal(claimed.key, liveIssue.key);

  await updateProject(testDb.ports, { key: "OPS", archived: false });
  const restored = await listReady(testDb.ports, { project: "OPS" });
  assert.deepEqual(
    restored.ready.map((issue) => issue.key),
    [archivedIssue.key],
  );
});

test("listReady reports the agent's active claim per project", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  await seedAgent("alpha");
  const tactics = await seedIssue({ project: "TAC" });
  const operations = await seedIssue({ project: "OPS" });

  const reader = { actor: "agent", agent: "alpha" } as const;

  const idle = await listReady(testDb.ports, undefined, reader);
  assert.deepEqual(idle.busy, []);

  const claimed = await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  assert.equal(claimed.key, tactics.key);

  const global = await listReady(testDb.ports, undefined, reader);
  assert.deepEqual(global.busy, [tactics.key]);

  const idleProject = await listReady(testDb.ports, { project: "OPS" }, reader);
  assert.deepEqual(idleProject.busy, []);
  assert.deepEqual(
    idleProject.ready.map((issue) => issue.key),
    [operations.key],
  );

  const claimedProject = await listReady(testDb.ports, { project: "TAC" }, reader);
  assert.deepEqual(claimedProject.busy, [tactics.key]);

  await submitForReview(testDb.ports, {
    key: tactics.key,
    agent: "alpha",
    summary: "ready for review",
  });

  const inReview = await listReady(testDb.ports, { project: "TAC" }, reader);
  assert.deepEqual(inReview.busy, [tactics.key]);

  await moveIssue(testDb.ports, {
    key: tactics.key,
    to: "in_progress",
    actor: "human",
  });

  await releaseClaim(testDb.ports, { key: tactics.key, agent: "alpha" });

  const released = await listReady(testDb.ports, { project: "TAC" }, reader);
  assert.deepEqual(released.busy, []);
});

// --- Claiming -------------------------------------------------------------

test("claimNext claims the highest-priority ready issue and appends one claim event", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  await seedIssue({ priority: 3 });
  const target = await seedIssue({ priority: 1 });
  await seedIssue({ priority: 2 });

  const claimed = await claimNext(testDb.ports, {}, "alpha");

  assert.equal(claimed.key, target.key);
  assert.equal(claimed.status, "in_progress");
  assert.equal(claimed.claimedBy, "alpha");
  assert.equal(claimed.priority, 1);
  assert.deepEqual(claimed.allowedTransitions, ["todo", "in_review"]);

  const current = await getIssue(testDb.ports, target.key);
  assert.equal(current.status, "in_progress");
  assert.equal(current.claimedBy, "alpha");

  const events = await testDb.ports.events.list(target.id);
  assert.deepEqual(
    events.map((event) => event.kind),
    ["created", "claim"],
  );
  const claims = withKind(events, "claim");
  assert.equal(claims.length, 1);
  assert.equal(claims[0]?.issueId, target.id);
  assert.equal(claims[0]?.actorType, "agent");
  assert.equal(claims[0]?.fromStatus, "todo");
  assert.equal(claims[0]?.toStatus, "in_progress");
  assert.equal(claims[0]?.body, null);
  assert.equal(await claimEventCount(), 1);
});

test("claimNext rejects an empty queue with no_ready_issue", async () => {
  await seedAgent("alpha");

  await assert.rejects(
    claimNext(testDb.ports, {}, "alpha"),
    rejectsWithServiceCode("no_ready_issue"),
  );

  await seedProject("TAC");
  await seedIssue({ status: "backlog" });
  await seedIssue({ status: "in_progress" });
  await seedIssue({ status: "done" });

  await assert.rejects(
    claimNext(testDb.ports, { project: "TAC" }, "alpha"),
    rejectsWithServiceCode("no_ready_issue"),
  );
  assert.equal(await claimEventCount(), 0);
});

test("claimNext rejects an agent that already holds an in_progress or in_review issue with agent_busy", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  const held = await seedIssue({ priority: 1 });
  await seedIssue({ priority: 2 });
  await seedIssue({ priority: 3 });

  await claimNext(testDb.ports, {}, "alpha");

  await assert.rejects(
    claimNext(testDb.ports, {}, "alpha"),
    (error: unknown) => {
      assert.ok(error instanceof ServiceError, `expected ServiceError, got ${String(error)}`);
      assert.equal(error.code, "agent_busy");
      assert.match(error.message, new RegExp(held.key));
      return true;
    },
  );

  await submitForReview(testDb.ports, {
    key: held.key,
    agent: "alpha",
    summary: "handing over",
  });

  await assert.rejects(
    claimNext(testDb.ports, {}, "alpha"),
    (error: unknown) => {
      assert.ok(error instanceof ServiceError, `expected ServiceError, got ${String(error)}`);
      assert.equal(error.code, "agent_busy");
      assert.match(error.message, new RegExp(held.key));
      return true;
    },
  );

  assert.deepEqual(await activeClaims("alpha"), [held.key]);
  assert.equal(await claimEventCount(), 1);
});

test("two agents racing one ready issue produce exactly one claim", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  await seedAgent("beta");
  const contest = await seedIssue({ title: "Contested" });

  const results = await Promise.allSettled(
    ["alpha", "beta"].map(async (agent) => ({
      agent,
      issue: await claimNext(testDb.ports, {}, agent),
    })),
  );

  const winners = fulfilledValues(results);
  const losers = rejectedReasons(results);
  assert.equal(winners.length, 1);
  assert.equal(losers.length, 1);

  const winner = winners[0];
  assert.ok(winner, "expected one fulfilled claim");
  const loserReason = losers[0];
  assert.ok(loserReason instanceof ServiceError, `expected ServiceError, got ${String(loserReason)}`);
  assert.equal(loserReason.code, "no_ready_issue");

  assert.equal(winner.issue.key, contest.key);
  assert.equal(winner.issue.status, "in_progress");
  assert.equal(winner.issue.claimedBy, winner.agent);

  const current = await getIssue(testDb.ports, contest.key);
  assert.equal(current.claimedBy, winner.agent);
  assert.equal(current.status, "in_progress");

  assert.equal(await claimEventCount(), 1);
  const events = await testDb.ports.events.list(contest.id);
  const claims = withKind(events, "claim");
  assert.equal(claims.length, 1);
  assert.equal(claims[0]?.fromStatus, "todo");
  assert.equal(claims[0]?.toStatus, "in_progress");
});

test("concurrent claims by the same agent in one project produce one success and one agent_busy", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  await seedIssue({ priority: 1 });
  await seedIssue({ priority: 2 });

  const results = await Promise.allSettled([
    claimNext(testDb.ports, { project: "TAC" }, "alpha"),
    claimNext(testDb.ports, { project: "TAC" }, "alpha"),
  ]);

  const claims = fulfilledValues(results);
  const failures = rejectedReasons(results);
  assert.equal(claims.length, 1);
  assert.equal(failures.length, 1);

  const claimed = claims[0];
  assert.ok(claimed, "expected one fulfilled claim");
  const failure = failures[0];
  assert.ok(failure instanceof ServiceError, `expected ServiceError, got ${String(failure)}`);
  assert.equal(failure.code, "agent_busy");
  assert.match(failure.message, new RegExp(claimed.key));

  assert.deepEqual(await activeClaims("alpha"), [claimed.key]);
  assert.equal(await claimEventCount(), 1);
});

test("concurrent claims by the same agent in different projects both succeed", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  await seedAgent("alpha");
  const tactics = await seedIssue({ project: "TAC" });
  const operations = await seedIssue({ project: "OPS" });

  const results = await Promise.allSettled([
    claimNext(testDb.ports, { project: "TAC" }, "alpha"),
    claimNext(testDb.ports, { project: "OPS" }, "alpha"),
  ]);

  const claims = fulfilledValues(results);
  assert.equal(claims.length, 2);
  assert.deepEqual(
    claims.map((claim) => claim.key).sort(),
    [tactics.key, operations.key].sort(),
  );
  for (const claim of claims) {
    assert.equal(claim.status, "in_progress");
    assert.equal(claim.claimedBy, "alpha");
  }

  assert.deepEqual(
    (await activeClaims("alpha")).sort(),
    [operations.key, tactics.key].sort(),
  );
  assert.equal(await claimEventCount(), 2);
});

test("raw SQL fences a second active claim per agent and project", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  await seedAgent("alpha");
  const first = await seedIssue({ project: "TAC", priority: 1 });
  const other = await seedIssue({ project: "OPS", priority: 1 });
  await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  const second = await seedIssue({ project: "TAC", priority: 2 });

  await testDb.db.query(
    `update issues set status = 'in_progress', claimed_by = $1 where key = $2`,
    ["alpha", other.key],
  );

  await assert.rejects(
    testDb.db.query(
      `update issues set status = 'in_progress', claimed_by = $1 where key = $2`,
      ["alpha", second.key],
    ),
    (error: unknown) => {
      assert.equal(pgErrorCode(error), "23505");
      assert.equal(
        pgErrorConstraint(error),
        "issues_one_active_claim_per_agent_project",
      );
      return true;
    },
  );

  const unchanged = await getIssue(testDb.ports, second.key);
  assert.equal(unchanged.status, "todo");
  assert.equal(unchanged.claimedBy, null);
  assert.deepEqual(
    (await activeClaims("alpha")).sort(),
    [first.key, other.key].sort(),
  );
});

test("moveIssue maps a second active claim in the same project to agent_busy and allows another project", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  await seedAgent("alpha");
  const held = await seedIssue({ project: "TAC", priority: 1 });
  await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  const target = await seedIssue({ project: "TAC", priority: 2 });

  await assert.rejects(
    moveIssue(testDb.ports, {
      key: target.key,
      to: "in_progress",
      actor: "agent",
      agent: "alpha",
    }),
    (error: unknown) => {
      assert.ok(error instanceof ServiceError, `expected ServiceError, got ${String(error)}`);
      assert.equal(error.code, "agent_busy");
      assert.match(error.message, new RegExp(held.key));
      return true;
    },
  );

  const current = await getIssue(testDb.ports, target.key);
  assert.equal(current.status, "todo");
  assert.equal(current.claimedBy, null);
  assert.deepEqual(
    (await testDb.ports.events.list(target.id)).map((event) => event.kind),
    ["created"],
  );
  assert.deepEqual(await activeClaims("alpha"), [held.key]);

  const operations = await seedIssue({ project: "OPS", priority: 1 });
  const moved = await moveIssue(testDb.ports, {
    key: operations.key,
    to: "in_progress",
    actor: "agent",
    agent: "alpha",
  });
  assert.equal(moved.status, "in_progress");
  assert.equal(moved.claimedBy, "alpha");
  assert.deepEqual(
    (await activeClaims("alpha")).sort(),
    [held.key, operations.key].sort(),
  );
});

test("a busy agent gets the edge or authority error before agent_busy", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  await seedAgent("alpha");
  await seedAgent("beta");
  await seedIssue({ project: "TAC", priority: 1 });
  await claimNext(testDb.ports, { project: "TAC" }, "alpha");

  const backlogIssue = await seedIssue({
    project: "TAC",
    title: "Illegal edge probe",
    status: "backlog",
  });
  await assert.rejects(
    moveIssue(testDb.ports, {
      key: backlogIssue.key,
      to: "in_progress",
      actor: "agent",
      agent: "alpha",
    }),
    rejectsWithServiceCode("illegal_transition"),
  );
  const backlogCurrent = await getIssue(testDb.ports, backlogIssue.key);
  assert.equal(backlogCurrent.status, "backlog");
  assert.equal(backlogCurrent.claimedBy, null);
  assert.deepEqual(
    (await testDb.ports.events.list(backlogIssue.id)).map((event) => event.kind),
    ["created"],
  );

  const foreignIssue = await seedIssue({
    project: "TAC",
    title: "Foreign claim probe",
  });
  await testDb.ports.issues.updateStatus({
    id: foreignIssue.id,
    status: "todo",
    claimedBy: "beta",
  });
  await assert.rejects(
    moveIssue(testDb.ports, {
      key: foreignIssue.key,
      to: "in_progress",
      actor: "agent",
      agent: "alpha",
    }),
    rejectsWithServiceCode("forbidden_transition"),
  );
  const foreignCurrent = await getIssue(testDb.ports, foreignIssue.key);
  assert.equal(foreignCurrent.status, "todo");
  assert.equal(foreignCurrent.claimedBy, "beta");
  assert.deepEqual(
    (await testDb.ports.events.list(foreignIssue.id)).map((event) => event.kind),
    ["created"],
  );
});

// --- Review and release ---------------------------------------------------

test("submitForReview records one review_submitted event and keeps the claim", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  const issue = await seedIssue({ priority: 1 });
  await claimNext(testDb.ports, {}, "alpha");

  const reviewed = await submitForReview(testDb.ports, {
    key: issue.key,
    agent: "alpha",
    summary: "  ready for review  ",
  });

  assert.equal(reviewed.status, "in_review");
  assert.equal(reviewed.claimedBy, "alpha");

  const current = await getIssue(testDb.ports, issue.key);
  assert.equal(current.status, "in_review");
  assert.equal(current.claimedBy, "alpha");

  const events = await testDb.ports.events.list(issue.id);
  const reviews = withKind(events, "review_submitted");
  assert.equal(reviews.length, 1);
  assert.equal(reviews[0]?.issueId, issue.id);
  assert.equal(reviews[0]?.actorType, "agent");
  assert.equal(reviews[0]?.fromStatus, "in_progress");
  assert.equal(reviews[0]?.toStatus, "in_review");
  assert.equal(reviews[0]?.body, "ready for review");
});

test("submitForReview rejects non-owners, blank summaries, released issues, double reviews, and unknown keys", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  await seedAgent("beta");
  const issue = await seedIssue({ priority: 1 });
  await claimNext(testDb.ports, {}, "alpha");

  await assert.rejects(
    submitForReview(testDb.ports, {
      key: issue.key,
      agent: "beta",
      summary: "not mine",
    }),
    rejectsWithServiceCode("forbidden_transition"),
  );
  assert.deepEqual(withKind(await testDb.ports.events.list(issue.id), "review_submitted"), []);

  for (const summary of ["", "   ", "\t\n "]) {
    await assert.rejects(
      submitForReview(testDb.ports, {
        key: issue.key,
        agent: "alpha",
        summary,
      }),
      rejectsWithServiceCode("validation"),
      JSON.stringify(summary),
    );
  }
  assert.deepEqual(withKind(await testDb.ports.events.list(issue.id), "review_submitted"), []);

  await releaseClaim(testDb.ports, { key: issue.key, agent: "alpha" });

  // A released issue is unclaimed, so the ownership gate fires before the
  // status gate and rejects the old claimant.
  await assert.rejects(
    submitForReview(testDb.ports, {
      key: issue.key,
      agent: "alpha",
      summary: "too late",
    }),
    rejectsWithServiceCode("forbidden_transition"),
  );

  await assert.rejects(
    submitForReview(testDb.ports, {
      key: "TAC-99",
      agent: "alpha",
      summary: "missing",
    }),
    rejectsWithServiceCode("not_found"),
  );
  assert.deepEqual(withKind(await testDb.ports.events.list(issue.id), "review_submitted"), []);

  // Re-claim, submit once, then a second submit hits the status gate.
  await claimNext(testDb.ports, {}, "alpha");
  await submitForReview(testDb.ports, {
    key: issue.key,
    agent: "alpha",
    summary: "first review",
  });
  await assert.rejects(
    submitForReview(testDb.ports, {
      key: issue.key,
      agent: "alpha",
      summary: "second review",
    }),
    rejectsWithServiceCode("illegal_transition"),
  );
  assert.equal(
    withKind(await testDb.ports.events.list(issue.id), "review_submitted").length,
    1,
  );
});

test("releaseClaim returns the issue to todo and records one release event", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  await seedAgent("beta");
  const issue = await seedIssue({ priority: 1 });
  await claimNext(testDb.ports, {}, "alpha");

  await assert.rejects(
    releaseClaim(testDb.ports, { key: issue.key, agent: "beta" }),
    rejectsWithServiceCode("forbidden_transition"),
  );
  const stillHeld = await getIssue(testDb.ports, issue.key);
  assert.equal(stillHeld.status, "in_progress");
  assert.equal(stillHeld.claimedBy, "alpha");
  assert.deepEqual(withKind(await testDb.ports.events.list(issue.id), "release"), []);

  const released = await releaseClaim(testDb.ports, {
    key: issue.key,
    agent: "alpha",
  });

  assert.equal(released.status, "todo");
  assert.equal(released.claimedBy, null);

  const events = await testDb.ports.events.list(issue.id);
  const releases = withKind(events, "release");
  assert.equal(releases.length, 1);
  assert.equal(releases[0]?.issueId, issue.id);
  assert.equal(releases[0]?.actorType, "agent");
  assert.equal(releases[0]?.fromStatus, "in_progress");
  assert.equal(releases[0]?.toStatus, "todo");
  assert.equal(releases[0]?.body, null);

  const current = await getIssue(testDb.ports, issue.key);
  assert.equal(current.status, "todo");
  assert.equal(current.claimedBy, null);
});

test("releaseClaim rejects an in_review issue with illegal_transition", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  const issue = await seedIssue({ project: "TAC", priority: 1 });
  await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  await submitForReview(testDb.ports, {
    key: issue.key,
    agent: "alpha",
    summary: "reviewing",
  });

  await assert.rejects(
    releaseClaim(testDb.ports, { key: issue.key, agent: "alpha" }),
    rejectsWithServiceCode("illegal_transition"),
  );

  const current = await getIssue(testDb.ports, issue.key);
  assert.equal(current.status, "in_review");
  assert.equal(current.claimedBy, "alpha");
});

// --- Comment ownership ----------------------------------------------------

test("commentOnIssue enforces agent ownership and requires a known agent identity", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  await seedAgent("beta");
  const claimed = await seedIssue({ priority: 1 });
  const unclaimed = await seedIssue({ priority: 2 });
  await claimNext(testDb.ports, {}, "alpha");

  await assert.rejects(
    commentOnIssue(testDb.ports, {
      key: claimed.key,
      body: "not mine",
      actor: "agent",
      agent: "beta",
    }),
    rejectsWithServiceCode("forbidden_transition"),
  );
  assert.deepEqual(withKind(await testDb.ports.events.list(claimed.id), "comment"), []);

  const owner = await commentOnIssue(testDb.ports, {
    key: claimed.key,
    body: "  owner here  ",
    actor: "agent",
    agent: "alpha",
  });
  assert.equal(owner.kind, "comment");
  assert.equal(owner.actorType, "agent");
  assert.equal(owner.body, "owner here");

  const human = await commentOnIssue(testDb.ports, {
    key: claimed.key,
    body: "human note",
    actor: "human",
  });
  assert.equal(human.actorType, "human");

  const onUnclaimed = await commentOnIssue(testDb.ports, {
    key: unclaimed.key,
    body: "free issue comment",
    actor: "agent",
    agent: "alpha",
  });
  assert.equal(onUnclaimed.actorType, "agent");

  await assert.rejects(
    commentOnIssue(testDb.ports, {
      key: claimed.key,
      body: "no identity",
      actor: "agent",
    }),
    rejectsWithServiceCode("validation"),
  );
  await assert.rejects(
    commentOnIssue(testDb.ports, {
      key: claimed.key,
      body: "ghost identity",
      actor: "agent",
      agent: "ghost",
    }),
    rejectsWithServiceCode("not_found"),
  );

  assert.equal(withKind(await testDb.ports.events.list(claimed.id), "comment").length, 2);
  assert.equal(withKind(await testDb.ports.events.list(unclaimed.id), "comment").length, 1);
});

// --- Freeing the claim fence ----------------------------------------------

test("releaseClaim frees the claim fence, letting the agent re-claim the released issue in the same project", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  const first = await seedIssue({ priority: 1 });

  const claimed = await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  assert.equal(claimed.key, first.key);

  await assert.rejects(
    claimNext(testDb.ports, { project: "TAC" }, "alpha"),
    rejectsWithServiceCode("agent_busy"),
  );

  await releaseClaim(testDb.ports, { key: first.key, agent: "alpha" });

  const reader = { actor: "agent", agent: "alpha" } as const;
  const released = await listReady(testDb.ports, { project: "TAC" }, reader);
  assert.deepEqual(released.busy, []);

  const next = await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  assert.equal(next.key, first.key);
  assert.equal(next.claimedBy, "alpha");
  assert.deepEqual(await activeClaims("alpha"), [first.key]);
});

test("a human moving an in_review issue to done frees the agent for the next claim in the same project", async () => {
  await seedProject("TAC");
  await seedAgent("alpha");
  const first = await seedIssue({ priority: 1 });
  const second = await seedIssue({ priority: 2 });

  await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  await submitForReview(testDb.ports, {
    key: first.key,
    agent: "alpha",
    summary: "finished",
  });
  const done = await moveIssue(testDb.ports, {
    key: first.key,
    to: "done",
    actor: "human",
  });
  assert.equal(done.status, "done");

  const next = await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  assert.equal(next.key, second.key);
  assert.equal(next.claimedBy, "alpha");
  assert.deepEqual(await activeClaims("alpha"), [second.key]);
});

test("blocking a claim frees only its project", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  await seedAgent("alpha");
  const first = await seedIssue({ project: "TAC", priority: 1 });
  const second = await seedIssue({ project: "TAC", priority: 2 });
  const operations = await seedIssue({ project: "OPS", priority: 1 });

  const claimedTactics = await claimNext(
    testDb.ports,
    { project: "TAC" },
    "alpha",
  );
  assert.equal(claimedTactics.key, first.key);
  const claimedOperations = await claimNext(
    testDb.ports,
    { project: "OPS" },
    "alpha",
  );
  assert.equal(claimedOperations.key, operations.key);

  await blockIssue(testDb.ports, {
    key: first.key,
    agent: "alpha",
    reason: "waiting on review",
  });

  assert.deepEqual(await activeClaims("alpha"), [operations.key]);

  const next = await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  assert.equal(next.key, second.key);
  assert.deepEqual(await activeClaims("alpha"), [operations.key, second.key]);

  const reader = { actor: "agent", agent: "alpha" } as const;
  const global = await listReady(testDb.ports, undefined, reader);
  assert.deepEqual(global.busy, [operations.key, second.key]);

  const stillClaimed = await getIssue(testDb.ports, operations.key);
  assert.equal(stillClaimed.claimedBy, "alpha");
});

test("completing an in_review issue frees only its project", async () => {
  await seedProject("TAC");
  await seedProject("OPS");
  await seedAgent("alpha");
  const first = await seedIssue({ project: "TAC", priority: 1 });
  const second = await seedIssue({ project: "TAC", priority: 2 });
  const operations = await seedIssue({ project: "OPS", priority: 1 });

  await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  await claimNext(testDb.ports, { project: "OPS" }, "alpha");

  await submitForReview(testDb.ports, {
    key: first.key,
    agent: "alpha",
    summary: "finished",
  });
  const done = await moveIssue(testDb.ports, {
    key: first.key,
    to: "done",
    actor: "human",
  });
  assert.equal(done.status, "done");

  assert.deepEqual(await activeClaims("alpha"), [operations.key]);

  const next = await claimNext(testDb.ports, { project: "TAC" }, "alpha");
  assert.equal(next.key, second.key);
  assert.deepEqual(await activeClaims("alpha"), [operations.key, second.key]);

  const reader = { actor: "agent", agent: "alpha" } as const;
  const global = await listReady(testDb.ports, undefined, reader);
  assert.deepEqual(global.busy, [operations.key, second.key]);
});

// --- Identity write fences ------------------------------------------------

test("moveIssue requires a registered agent identity", async () => {
  await seedProject("TAC");
  const issue = await seedIssue({ priority: 1 });

  await assert.rejects(
    moveIssue(testDb.ports, {
      key: issue.key,
      to: "in_progress",
      actor: "agent",
      agent: "ghost",
    }),
    rejectsWithServiceCode("not_found"),
  );

  const current = await getIssue(testDb.ports, issue.key);
  assert.equal(current.status, "todo");
  assert.equal(current.claimedBy, null);
});

test("raw SQL cannot set issues.claimed_by to an unregistered agent", async () => {
  await seedProject("TAC");
  const issue = await seedIssue({ priority: 1 });

  await assert.rejects(
    testDb.db.query(
      `update issues set claimed_by = $1 where key = $2`,
      ["ghost", issue.key],
    ),
    (error: unknown) => pgErrorCode(error) === "23503",
  );

  const current = await getIssue(testDb.ports, issue.key);
  assert.equal(current.claimedBy, null);
});
