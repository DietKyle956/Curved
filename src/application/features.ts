import { resolveContext } from "../domain/actors.ts";
import { ServiceError } from "../domain/errors.ts";
import {
  allowedFeatureTransitions,
  isLegalFeatureTransition,
} from "../domain/features.ts";
import type { Feature } from "../domain/types.ts";
import {
  validateFeatureDescription,
  validateFeatureNumber,
  validateFeatureStatus,
  validateFeatureTitle,
  validateProjectKey,
} from "../domain/validation.ts";
import type { FeatureRecord, Ports, TransactionPorts } from "./ports.ts";

export interface CreateFeatureInput {
  project: string;
  title: string;
  description?: string;
  actor?: string;
  agent?: string;
}

export interface ListFeaturesInput {
  project: string;
  status?: string;
}

export interface MoveFeatureInput {
  project: string;
  number: number;
  status: string;
  actor?: string;
  agent?: string;
}

function toFeature(record: FeatureRecord): Feature {
  return {
    id: record.id,
    projectId: record.projectId,
    projectKey: record.projectKey,
    number: record.number,
    title: record.title,
    description: record.description,
    status: record.status,
    allowedTransitions: [...allowedFeatureTransitions(record.status)],
    createdAt: record.createdAt.toISOString(),
    updatedAt: record.updatedAt.toISOString(),
  };
}

/**
 * Adds a feature to a project's numbered list. Humans and agents may both
 * plan one; the number and starting status are assigned by the repository.
 */
export async function createFeature(
  ports: Ports,
  input: CreateFeatureInput,
): Promise<Feature> {
  const project = validateProjectKey(input.project);
  const title = validateFeatureTitle(input.title);
  const description = validateFeatureDescription(input.description ?? "");
  const { actor } = resolveContext({ actor: input.actor, agent: input.agent });
  if (actor !== "human" && actor !== "agent") {
    throw new ServiceError(
      "forbidden_transition",
      `actor "${actor}" may not create features in project "${project}"`,
    );
  }

  return ports.transaction(async (tx) => {
    const created = await tx.features.create({
      projectKey: project,
      title,
      description,
    });
    if (created === null) {
      throw new ServiceError("not_found", `project "${project}" not found`);
    }
    return toFeature(created);
  });
}

/**
 * Lists a project's features in number order, optionally narrowed to one
 * status. Reading needs no actor.
 */
export async function listFeatures(
  ports: TransactionPorts,
  input: ListFeaturesInput,
): Promise<Feature[]> {
  const project = validateProjectKey(input.project);
  const status =
    input.status === undefined ? undefined : validateFeatureStatus(input.status);
  const existing = await ports.projects.findByKey(project);
  if (existing === null) {
    throw new ServiceError("not_found", `project "${project}" not found`);
  }

  const rows = await ports.features.list({ projectKey: project, status });
  return rows.map(toFeature);
}

/**
 * Moves a feature along the closed planned/in_progress/done graph. The move is
 * human only: features are plan state, not agent work.
 */
export async function moveFeature(
  ports: Ports,
  input: MoveFeatureInput,
): Promise<Feature> {
  const project = validateProjectKey(input.project);
  const number = validateFeatureNumber(input.number);
  const status = validateFeatureStatus(input.status);
  const { actor } = resolveContext({ actor: input.actor, agent: input.agent });
  if (actor !== "human") {
    throw new ServiceError(
      "forbidden_transition",
      `actor "${actor}" may not move features`,
    );
  }

  return ports.transaction(async (tx) => {
    const locked = await tx.features.lockByNumber({ projectKey: project, number });
    if (locked === null) {
      throw new ServiceError(
        "not_found",
        `feature F${number} not found in project "${project}"`,
      );
    }
    if (!isLegalFeatureTransition(locked.status, status)) {
      throw new ServiceError(
        "illegal_transition",
        `feature F${number} cannot move from "${locked.status}" to "${status}"`,
      );
    }

    return toFeature(await tx.features.updateStatus({ id: locked.id, status }));
  });
}
