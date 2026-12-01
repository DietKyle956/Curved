import {
  resolveContext,
  validateActor,
} from "../domain/actors.ts";
import type { IssueContext } from "../domain/actors.ts";
import { nextClaimedBy } from "../domain/claim.ts";
import { ServiceError } from "../domain/errors.ts";
import { parseIssueKey } from "../domain/keys.ts";
import { mayMove } from "../domain/move-policy.ts";
import { isSealedSpec, unfinishedChildren } from "../domain/spec.ts";
import { DEFAULT_PRIORITY, DEFAULT_STATUS } from "../domain/status.ts";
import type { ActorType, Status } from "../domain/status.ts";
import { isLegalTransition } from "../domain/transition.ts";
import { emptyMeta } from "../domain/types.ts";
import type { Issue, IssueEvent, IssueRef } from "../domain/types.ts";
import {
  validatePriority,
  validateProjectKey,
  validateStatus,
  validateTitle,
} from "../domain/validation.ts";
import { hydrateIssue, toIssue } from "./issue-read-model.ts";
import { ActiveClaimConflict } from "./ports.ts";
import type { LockedIssueRecord, Ports, TransactionPorts } from "./ports.ts";
import { activeClaimKeys, busyMessage } from "./queue.ts";

export interface CreateIssueInput {
  project: string;
  title: string;
  description?: string;
  priority?: number;
  status?: string;
  parent?: string;
  /** Creates a planning spec, which is human-only and always starts in todo. */
  spec?: boolean;
  actor?: string;
}

export async function createIssue(
  ports: Ports,
  input: CreateIssueInput,
): Promise<Issue> {
  const project = validateProjectKey(input.project);
  const title = validateTitle(input.title);
  const description = input.description ?? "";
  const priority = validatePriority(input.priority ?? DEFAULT_PRIORITY);
  const actor = validateActor(input.actor ?? "human");
  const spec = input.spec === true;

  let status: Status;
  if (spec) {
    if (actor !== "human") {
      throw new ServiceError(
        "forbidden_transition",
        `actor "${actor}" may not create a spec issue`,
      );
    }
    const requested =
      input.status === undefined ? "todo" : validateStatus(input.status);
    if (requested !== "todo") {
      throw new ServiceError(
        "validation",
        `a spec issue must start in "todo", not "${requested}"`,
      );
    }
    status = "todo";
  } else {
    status = validateStatus(input.status ?? DEFAULT_STATUS);
  }

  return ports.transaction(async (tx) => {
    let parentId: number | null = null;
    if (input.parent !== undefined) {
      const parentKey = parseIssueKey(input.parent).key;
      const parent = await tx.issues.findByKey(parentKey);
      if (parent === null) {
        throw new ServiceError(
          "not_found",
          `parent issue "${parentKey}" not found`,
        );
      }
      if (parent.projectKey !== project) {
        const target = await tx.projects.findByKey(project);
        if (target === null) {
          throw new ServiceError(
            "not_found",
            `project "${project}" not found`,
          );
        }
        throw new ServiceError(
          "validation",
          `parent issue "${parentKey}" is in project "${parent.projectKey}", not "${project}"`,
        );
      }
      // Lock the parent before the insert so a concurrent spec-to-done move
      // and a new child serialize instead of interleaving.
      const lockedParent = await tx.issues.lockByKey(parentKey);
      if (lockedParent !== null && isSealedSpec(lockedParent)) {
        throw new ServiceError(
          "validation",
          `cannot add a child to spec "${parentKey}" while it is done`,
        );
      }
      parentId = parent.id;
    }

    const created = await tx.issues.create({
      projectKey: project,
      title,
      description,
      status,
      priority,
      parentId,
      isSpec: spec,
    });
    if (created === null) {
      throw new ServiceError("not_found", `project "${project}" not found`);
    }

    const issue = toIssue(created, { actor, agent: null });
    await tx.events.append({
      issueId: issue.id,
      kind: "created",
      actorType: actor,
      fromStatus: null,
      toStatus: issue.status,
      body: null,
    });
    return issue;
  });
}

export async function listIssues(
  ports: TransactionPorts,
  filter?: { project?: string; status?: string },
  context?: IssueContext,
): Promise<Issue[]> {
  const resolved = resolveContext(context);
  let project: string | null = null;
  if (filter?.project !== undefined) {
    project = validateProjectKey(filter.project);
  }
  const status =
    filter?.status === undefined ? null : validateStatus(filter.status);

  const rows = await ports.issues.list({ project, status });
  if (rows.length > 0) {
    const meta = await ports.meta.loadForIds(rows.map((row) => row.id));
    return rows.map((row) =>
      toIssue(row, resolved, meta.get(row.id) ?? emptyMeta()),
    );
  }
  // An empty list may mean an unknown project rather than an empty one.
  if (project !== null) {
    const existing = await ports.projects.findByKey(project);
    if (existing === null) {
      throw new ServiceError("not_found", `project "${project}" not found`);
    }
  }
  return [];
}

interface StatusTransitionInput {
  to: Status;
  actor: ActorType;
  agent: string | null;
  body: string | null;
  /** The issue-kind graph to consult: the pre-mark kind for spec normalization. */
  isSpec: boolean;
}

/**
 * Validates a transition against the edge graph and the actor/claim policy.
 * Pure: reads only the locked record and the input.
 */
function assertStatusTransition(
  locked: LockedIssueRecord,
  input: StatusTransitionInput,
): void {
  const from = locked.status;
  if (!isLegalTransition(from, input.to, input.isSpec)) {
    throw new ServiceError(
      "illegal_transition",
      `issue "${locked.key}" cannot move from "${from}" to "${input.to}"`,
    );
  }
  if (
    !mayMove(
      input.actor,
      input.agent,
      from,
      input.to,
      locked.claimedBy,
      input.isSpec,
    )
  ) {
    const who =
      input.agent === null ? input.actor : `${input.actor} "${input.agent}"`;
    throw new ServiceError(
      "forbidden_transition",
      `${who} may not move issue "${locked.key}" from "${from}" to "${input.to}"`,
    );
  }
}

/**
 * The single writer for `status`-kind transitions in the issue use cases (the
 * normal move and spec marking): re-validates the transition, moves the claim,
 * and records the `status` event. Other use cases in `queue.ts` record their own
 * event kinds. Callers reload the issue afterwards.
 */
async function writeStatusTransition(
  ports: TransactionPorts,
  locked: LockedIssueRecord,
  input: StatusTransitionInput,
): Promise<void> {
  const from = locked.status;
  assertStatusTransition(locked, input);
  const claimedBy = nextClaimedBy(
    input.actor,
    input.agent,
    input.to,
    locked.claimedBy,
  );
  await ports.issues.updateStatus({
    id: locked.id,
    status: input.to,
    claimedBy,
  });
  await ports.events.append({
    issueId: locked.id,
    kind: "status",
    actorType: input.actor,
    fromStatus: from,
    toStatus: input.to,
    body: input.body,
  });
}

export interface UpdateIssueInput {
  key: string;
  title?: string;
  description?: string;
  priority?: number;
  /** Marks (true) or unmarks (false) the issue as a spec; humans only. */
  spec?: boolean;
  actor?: string;
  agent?: string;
}

/**
 * Edits an issue's mutable fields. Field edits are not status history, so no
 * event is appended; marking or unmarking a spec appends one `spec` event.
 * Only humans may edit.
 */
export async function updateIssue(
  ports: Ports,
  input: UpdateIssueInput,
): Promise<Issue> {
  const { actor } = resolveContext({ actor: input.actor, agent: input.agent });
  if (actor !== "human") {
    throw new ServiceError(
      "forbidden_transition",
      `actor "${actor}" may not edit issue "${input.key}"`,
    );
  }
  if (
    input.title === undefined &&
    input.description === undefined &&
    input.priority === undefined &&
    input.spec === undefined
  ) {
    throw new ServiceError(
      "validation",
      "at least one of title, description, priority, or spec is required",
    );
  }

  const title = input.title === undefined ? null : validateTitle(input.title);
  const description = input.description ?? null;
  const priority =
    input.priority === undefined ? null : validatePriority(input.priority);
  const key = parseIssueKey(input.key).key;

  return ports.transaction(async (tx) => {
    const locked = await tx.issues.lockByKey(key);
    if (locked === null) {
      throw new ServiceError("not_found", `issue "${key}" not found`);
    }

    if (input.spec === true && !locked.isSpec) {
      if (locked.status === "in_review") {
        throw new ServiceError(
          "validation",
          `issue "${key}" cannot become a spec from "in_review"; move it first`,
        );
      }
      await tx.issues.updateSpec({ id: locked.id, isSpec: true });
      await tx.events.append({
        issueId: locked.id,
        kind: "spec",
        actorType: "human",
        fromStatus: null,
        toStatus: null,
        body: "marked as spec",
      });
      if (locked.status === "backlog") {
        // Pass the pre-mark kind (non-spec): this backlog-to-todo normalization
        // is a regular legal edge even though the row is already a spec now.
        await writeStatusTransition(tx, locked, {
          to: "todo",
          actor: "human",
          agent: null,
          body: null,
          isSpec: locked.isSpec,
        });
      }
    } else if (input.spec === false && locked.isSpec) {
      await tx.issues.updateSpec({ id: locked.id, isSpec: false });
      await tx.events.append({
        issueId: locked.id,
        kind: "spec",
        actorType: "human",
        fromStatus: null,
        toStatus: null,
        body: "unmarked",
      });
    }

    const updated = await tx.issues.updateFields({
      key,
      title,
      description,
      priority,
    });
    if (updated === null) {
      throw new ServiceError("not_found", `issue "${key}" not found`);
    }
    return hydrateIssue(tx, updated.id, { actor: "human", agent: null });
  });
}

export async function getIssue(
  ports: TransactionPorts,
  key: string,
  context?: IssueContext,
): Promise<Issue> {
  const resolved = resolveContext(context);
  const canonical = parseIssueKey(key).key;
  const record = await ports.issues.findByKey(canonical);
  if (record === null) {
    throw new ServiceError("not_found", `issue "${canonical}" not found`);
  }
  const meta =
    (await ports.meta.loadForIds([record.id])).get(record.id) ?? emptyMeta();
  return toIssue(record, resolved, meta);
}

export interface IssueTimeline {
  issue: Issue;
  events: IssueEvent[];
  children: IssueRef[];
}

export async function getIssueTimeline(
  ports: TransactionPorts,
  key: string,
  context?: IssueContext,
): Promise<IssueTimeline> {
  const issue = await getIssue(ports, key, context);
  const events = await ports.events.list(issue.id);
  const children = await ports.issues.listChildren(issue.id);
  return { issue, events, children };
}

export interface MoveIssueInput {
  key: string;
  to: string;
  actor?: string;
  agent?: string;
  body?: string;
}

export async function moveIssue(
  ports: Ports,
  input: MoveIssueInput,
): Promise<Issue> {
  const key = parseIssueKey(input.key).key;
  const to = validateStatus(input.to);
  const { actor, agent } = resolveContext({
    actor: input.actor,
    agent: input.agent,
  });
  let claimAgent: string | null = null;
  if (actor === "agent") {
    if (agent === null) {
      throw new ServiceError(
        "validation",
        'actor "agent" requires an agent identity',
      );
    }
    claimAgent = agent;
    if ((await ports.agents.findByName(agent.trim())) === null) {
      throw new ServiceError("not_found", `agent "${agent.trim()}" not found`);
    }
  }
  const body = input.body?.trim() ?? "";

  let claimProjectKey: string | null = null;
  try {
    return await ports.transaction(async (tx) => {
      if (claimAgent !== null && to === "in_progress") {
        await tx.agents.acquireClaimLock(claimAgent);
      }
      // Read the child's parent before locking so a reopen takes the parent
      // lock first; the spec done guard takes the same order.
      const pre = await tx.issues.findByKey(key);
      if (pre === null) {
        throw new ServiceError("not_found", `issue "${key}" not found`);
      }
      let parentLocked: LockedIssueRecord | null = null;
      let parentKey: string | null = null;
      if (to === "todo" && pre.parentId !== null) {
        const parent = await tx.issues.findById(pre.parentId);
        if (parent !== null) {
          parentKey = parent.key;
          parentLocked = await tx.issues.lockByKey(parent.key);
        }
      }

      const locked = await tx.issues.lockByKey(key);
      if (locked === null) {
        throw new ServiceError("not_found", `issue "${key}" not found`);
      }
      claimProjectKey = locked.projectKey;

      if (locked.isSpec && actor !== "human") {
        const who = agent === null ? actor : `${actor} "${agent}"`;
        throw new ServiceError(
          "forbidden_transition",
          `${who} may not move spec issue "${key}"`,
        );
      }
      const transition: StatusTransitionInput = {
        to,
        actor,
        agent,
        body: body.length === 0 ? null : body,
        isSpec: locked.isSpec,
      };
      // Validation runs before the claim fence so a busy agent still gets the
      // edge/authority error first, matching the pre-refactor order.
      assertStatusTransition(locked, transition);
      if (claimAgent !== null && to === "in_progress") {
        const held = await tx.issues.findActiveClaims(claimAgent);
        const keys = activeClaimKeys(held, locked.projectKey);
        if (keys.length > 0) {
          throw new ServiceError("agent_busy", busyMessage(claimAgent, keys));
        }
      }

      if (locked.isSpec && to === "done") {
        const unfinished = unfinishedChildren(
          await tx.issues.listChildren(locked.id),
        );
        if (unfinished.length > 0) {
          throw new ServiceError(
            "illegal_transition",
            `spec issue "${key}" cannot move to "done" while child issues ${unfinished.join(", ")} are not done`,
          );
        }
      }
      if (
        locked.status === "done" &&
        to === "todo" &&
        parentKey !== null &&
        parentLocked !== null &&
        isSealedSpec(parentLocked)
      ) {
        throw new ServiceError(
          "illegal_transition",
          `issue "${key}" cannot reopen while its parent spec "${parentKey}" is done`,
        );
      }

      await writeStatusTransition(tx, locked, transition);

      return hydrateIssue(tx, locked.id, { actor, agent });
    });
  } catch (error) {
    if (!(error instanceof ActiveClaimConflict)) {
      throw error;
    }
    if (claimAgent === null) {
      throw error;
    }
    if (claimProjectKey === null) {
      // The target row was never locked, so no project scope exists; surface
      // the invariant violation instead of widening to every claim.
      throw error;
    }
    const held = await ports.issues.findActiveClaims(claimAgent);
    const keys = activeClaimKeys(held, claimProjectKey);
    if (keys.length === 0) {
      throw error;
    }
    throw new ServiceError("agent_busy", busyMessage(claimAgent, keys));
  }
}
