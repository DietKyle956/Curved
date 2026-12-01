import { resolveContext } from "../domain/actors.ts";
import type { IssueContext, ResolvedContext } from "../domain/actors.ts";
import { ServiceError } from "../domain/errors.ts";
import { parseIssueKey } from "../domain/keys.ts";
import type { Issue } from "../domain/types.ts";
import {
  validateProjectKey,
  validateReviewSummary,
} from "../domain/validation.ts";
import { ensureAgentExists } from "./agents.ts";
import { hydrateIssue, toIssue } from "./issue-read-model.ts";
import { ActiveClaimConflict } from "./ports.ts";
import type { Ports, TransactionPorts } from "./ports.ts";

export interface ReadyQueue {
  ready: Issue[];
  /**
   * The reading agent's active issue keys, one per occupied project; empty
   * when the agent is idle or the reader is not an agent.
   */
  busy: string[];
}

/**
 * The `agent_busy` message for a set of active claims already in project-key
 * then issue-number order.
 */
export function busyMessage(agent: string, keys: string[]): string {
  if (keys.length === 0) {
    return `agent "${agent}" already holds an active issue`;
  }
  if (keys.length === 1) {
    return `agent "${agent}" already holds issue "${keys[0]}"`;
  }
  const quoted = keys.map((key) => `"${key}"`).join(", ");
  return `agent "${agent}" already holds issues ${quoted}`;
}

/**
 * The keys of a set of active claims in the given project, preserving the
 * claims' order. A null project means every project.
 */
export function activeClaimKeys(
  claims: readonly { key: string; projectKey: string }[],
  project: string | null,
): string[] {
  return claims
    .filter((claim) => project === null || claim.projectKey === project)
    .map((claim) => claim.key);
}

/**
 * Resolves the optional project filter: absent means every project, present
 * must name an existing project.
 */
async function resolveProjectFilter(
  ports: TransactionPorts,
  raw: string | undefined,
): Promise<string | null> {
  if (raw === undefined) {
    return null;
  }
  const project = validateProjectKey(raw);
  const existing = await ports.projects.findByKey(project);
  if (existing === null) {
    throw new ServiceError("not_found", `project "${project}" not found`);
  }
  return project;
}

/**
 * The ready backlog together with the reading agent's active claims in scope,
 * so a worker can tell it is already busy before it tries to claim again.
 */
export async function listReady(
  ports: TransactionPorts,
  options?: { project?: string },
  context?: IssueContext,
): Promise<ReadyQueue> {
  const resolved: ResolvedContext = resolveContext(context);
  const project = await resolveProjectFilter(ports, options?.project);

  const rows = await ports.issues.listReady({ project });
  const meta = await ports.meta.loadForIds(rows.map((row) => row.id));

  let busy: string[] = [];
  if (resolved.actor === "agent" && resolved.agent !== null) {
    const claims = await ports.issues.findActiveClaims(resolved.agent);
    busy = activeClaimKeys(claims, project);
  }

  return {
    ready: rows.map((row) => toIssue(row, resolved, meta.get(row.id))),
    busy,
  };
}

/**
 * Claims the highest-priority ready issue for an agent. Claims by the same
 * agent serialize on an advisory lock, and different agents compete through
 * `skip locked` so they never pile up behind one row. An agent may hold one
 * active issue per project, so projects it already occupies are skipped.
 */
export async function claimNext(
  ports: Ports,
  options: { project?: string },
  agent: string,
): Promise<Issue> {
  const agentName = agent.trim();
  await ensureAgentExists(ports, agentName);
  const project = await resolveProjectFilter(ports, options.project);

  if (project !== null) {
    const held = await ports.issues.findActiveClaims(agentName);
    const keys = activeClaimKeys(held, project);
    if (keys.length > 0) {
      throw new ServiceError("agent_busy", busyMessage(agentName, keys));
    }
  }

  let candidateProjectKey: string | null = null;
  try {
    return await ports.transaction(async (tx) => {
      await tx.agents.acquireClaimLock(agentName);

      const candidate = await tx.issues.lockClaimCandidate({
        project,
        agent: agentName,
      });
      if (candidate === null) {
        const rows = await tx.issues.listReady({ project });
        if (rows.length === 0) {
          throw new ServiceError(
            "no_ready_issue",
            `no ready issue is available for agent "${agentName}"`,
          );
        }
        const held = await tx.issues.findActiveClaims(agentName);
        const keys = activeClaimKeys(held, project);
        if (keys.length === 0) {
          throw new ServiceError(
            "no_ready_issue",
            `no ready issue is available for agent "${agentName}"`,
          );
        }
        throw new ServiceError("agent_busy", busyMessage(agentName, keys));
      }
      candidateProjectKey = candidate.projectKey;

      await tx.issues.updateStatus({
        id: candidate.id,
        status: "in_progress",
        claimedBy: agentName,
      });
      await tx.events.append({
        issueId: candidate.id,
        kind: "claim",
        actorType: "agent",
        fromStatus: "todo",
        toStatus: "in_progress",
        body: null,
      });

      return hydrateIssue(tx, candidate.id, {
        actor: "agent",
        agent: agentName,
      });
    });
  } catch (error) {
    if (!(error instanceof ActiveClaimConflict)) {
      throw error;
    }
    if (candidateProjectKey === null) {
      // The candidate lock was never reached, so this conflict cannot name a
      // project; surface the invariant violation instead of guessing.
      throw error;
    }
    const held = await ports.issues.findActiveClaims(agentName);
    const keys = activeClaimKeys(held, candidateProjectKey);
    if (keys.length === 0) {
      throw error;
    }
    throw new ServiceError("agent_busy", busyMessage(agentName, keys));
  }
}

/**
 * Submits an agent's claimed issue for review. Ownership is checked here
 * explicitly because this is not a generic status move.
 */
export async function submitForReview(
  ports: Ports,
  input: { key: string; agent: string; summary: string },
): Promise<Issue> {
  const agent = input.agent.trim();
  await ensureAgentExists(ports, agent);
  const summary = validateReviewSummary(input.summary);
  const key = parseIssueKey(input.key).key;

  return ports.transaction(async (tx) => {
    const locked = await tx.issues.lockByKey(key);
    if (locked === null) {
      throw new ServiceError("not_found", `issue "${key}" not found`);
    }
    if (locked.claimedBy !== agent) {
      throw new ServiceError(
        "forbidden_transition",
        `agent "${agent}" may not review issue "${key}" claimed by "${locked.claimedBy}"`,
      );
    }
    if (locked.status !== "in_progress") {
      throw new ServiceError(
        "illegal_transition",
        `issue "${key}" cannot be submitted for review from "${locked.status}"`,
      );
    }

    await tx.issues.updateStatus({
      id: locked.id,
      status: "in_review",
      claimedBy: agent,
    });
    await tx.events.append({
      issueId: locked.id,
      kind: "review_submitted",
      actorType: "agent",
      fromStatus: "in_progress",
      toStatus: "in_review",
      body: summary,
    });

    return hydrateIssue(tx, locked.id, { actor: "agent", agent });
  });
}

/**
 * Returns an agent's claimed issue to the ready backlog. Ownership is checked
 * here explicitly because this is not a generic status move.
 */
export async function releaseClaim(
  ports: Ports,
  input: { key: string; agent: string },
): Promise<Issue> {
  const agent = input.agent.trim();
  await ensureAgentExists(ports, agent);
  const key = parseIssueKey(input.key).key;

  return ports.transaction(async (tx) => {
    const locked = await tx.issues.lockByKey(key);
    if (locked === null) {
      throw new ServiceError("not_found", `issue "${key}" not found`);
    }
    if (locked.claimedBy !== agent) {
      throw new ServiceError(
        "forbidden_transition",
        `agent "${agent}" may not release issue "${key}" claimed by "${locked.claimedBy}"`,
      );
    }
    if (locked.status !== "in_progress") {
      throw new ServiceError(
        "illegal_transition",
        `issue "${key}" cannot be released from "${locked.status}"`,
      );
    }

    await tx.issues.updateStatus({
      id: locked.id,
      status: "todo",
      claimedBy: null,
    });
    await tx.events.append({
      issueId: locked.id,
      kind: "release",
      actorType: "agent",
      fromStatus: "in_progress",
      toStatus: "todo",
      body: null,
    });

    return hydrateIssue(tx, locked.id, { actor: "agent", agent });
  });
}
