import { mayChangeRelations, resolveContext } from "../domain/actors.ts";
import { ServiceError } from "../domain/errors.ts";
import { parseIssueKey } from "../domain/keys.ts";
import type { Issue } from "../domain/types.ts";
import { hydrateIssue } from "./issue-read-model.ts";
import type { Ports } from "./ports.ts";

export interface AddRelationInput {
  blocked: string;
  blocking: string;
  actor?: string;
  agent?: string;
}

/**
 * Records that one issue blocks another. Humans and agents may add a relation;
 * the git and system actors may not. Any existing issue in any project may sit
 * on either side, including cross-project edges and specs, and neither issue
 * needs a claim. The edge is idempotent: a duplicate add writes no second event.
 * Agent events carry the agent name in the body, so an agent actor requires a
 * non-empty agent identity.
 */
export async function addRelation(
  ports: Ports,
  input: AddRelationInput,
): Promise<Issue> {
  const context = resolveContext({ actor: input.actor, agent: input.agent });
  if (!mayChangeRelations(context.actor)) {
    throw new ServiceError(
      "forbidden_transition",
      `actor "${context.actor}" may not add a relation to issue "${input.blocked}"`,
    );
  }
  if (context.actor === "agent" && context.agent === null) {
    throw new ServiceError(
      "validation",
      'actor "agent" requires an agent identity; use --as-agent or pass --agent <name>',
    );
  }

  const blockedKey = parseIssueKey(input.blocked).key;
  const blockingKey = parseIssueKey(input.blocking).key;
  if (blockedKey === blockingKey) {
    throw new ServiceError(
      "validation",
      `issue "${blockedKey}" cannot block itself`,
    );
  }

  const blocked = await ports.issues.findByKey(blockedKey);
  if (blocked === null) {
    throw new ServiceError("not_found", `issue "${blockedKey}" not found`);
  }
  const blocking = await ports.issues.findByKey(blockingKey);
  if (blocking === null) {
    throw new ServiceError("not_found", `issue "${blockingKey}" not found`);
  }

  return ports.transaction(async (tx) => {
    const inserted = await tx.relations.add({
      blockingIssueId: blocking.id,
      blockedIssueId: blocked.id,
    });
    if (inserted) {
      const base = { blocking: blockingKey, blocked: blockedKey };
      await tx.events.append({
        issueId: blocked.id,
        kind: "relation",
        actorType: context.actor,
        fromStatus: null,
        toStatus: null,
        body: JSON.stringify(
          context.agent === null ? base : { ...base, agent: context.agent },
        ),
      });
    }

    return hydrateIssue(tx, blocked.id, context);
  });
}

export interface RemoveRelationInput {
  blocked: string;
  blocking: string;
  actor?: string;
  agent?: string;
}

/**
 * Removes a blocking relation. Humans and agents may remove a relation; the git
 * and system actors may not. Any existing issue in any project may sit on
 * either side, including cross-project edges and specs, and neither issue needs
 * a claim. The edge removal is idempotent: a missing edge writes no event.
 * Agent events carry the agent name in the body, so an agent actor requires a
 * non-empty agent identity.
 */
export async function removeRelation(
  ports: Ports,
  input: RemoveRelationInput,
): Promise<Issue> {
  const context = resolveContext({ actor: input.actor, agent: input.agent });
  if (!mayChangeRelations(context.actor)) {
    throw new ServiceError(
      "forbidden_transition",
      `actor "${context.actor}" may not remove a relation from issue "${input.blocked}"`,
    );
  }
  if (context.actor === "agent" && context.agent === null) {
    throw new ServiceError(
      "validation",
      'actor "agent" requires an agent identity; use --as-agent or pass --agent <name>',
    );
  }

  const blockedKey = parseIssueKey(input.blocked).key;
  const blockingKey = parseIssueKey(input.blocking).key;
  if (blockedKey === blockingKey) {
    throw new ServiceError(
      "validation",
      `issue "${blockedKey}" cannot block itself`,
    );
  }

  const blocked = await ports.issues.findByKey(blockedKey);
  if (blocked === null) {
    throw new ServiceError("not_found", `issue "${blockedKey}" not found`);
  }
  const blocking = await ports.issues.findByKey(blockingKey);
  if (blocking === null) {
    throw new ServiceError("not_found", `issue "${blockingKey}" not found`);
  }

  return ports.transaction(async (tx) => {
    const removed = await tx.relations.remove({
      blockingIssueId: blocking.id,
      blockedIssueId: blocked.id,
    });
    if (removed) {
      const base = { blocking: blockingKey, blocked: blockedKey, removed: true };
      await tx.events.append({
        issueId: blocked.id,
        kind: "relation",
        actorType: context.actor,
        fromStatus: null,
        toStatus: null,
        body: JSON.stringify(
          context.agent === null ? base : { ...base, agent: context.agent },
        ),
      });
    }

    return hydrateIssue(tx, blocked.id, context);
  });
}
