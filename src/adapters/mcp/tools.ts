import type { CallToolResult } from "@modelcontextprotocol/server";
import { z } from "zod";
import { ServiceError } from "../../domain/errors.ts";
import { FEATURE_STATUSES } from "../../domain/features.ts";
import { ISSUE_KEY_PATTERN, PROJECT_KEY_PATTERN } from "../../domain/keys.ts";
import { FEATURE_TITLE_MAX_LENGTH } from "../../domain/validation.ts";
import type { Ports } from "../../application/ports.ts";
import { blockIssue } from "../../application/blocking.ts";
import { commentOnIssue } from "../../application/comments.ts";
import {
  createFeature as createFeatureService,
  listFeatures as listFeaturesService,
} from "../../application/features.ts";
import {
  createIssue as createIssueService,
  getIssueTimeline,
} from "../../application/issues.ts";
import {
  claimNext as claimNextService,
  listReady as listReadyService,
  releaseClaim as releaseClaimService,
  submitForReview as submitForReviewService,
} from "../../application/queue.ts";
import {
  addRelation as addRelationService,
  removeRelation as removeRelationService,
} from "../../application/relations.ts";

export const projectSchema = z
  .string()
  .regex(
    PROJECT_KEY_PATTERN,
    `project key must match ${PROJECT_KEY_PATTERN.source}`,
  );
// The pattern comes from the domain; the message is pinned API text and
// deliberately spells the key format without the parsing capture groups.
export const issueKeySchema = z
  .string()
  .regex(
    ISSUE_KEY_PATTERN,
    "issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$",
  );
export const titleSchema = z.string().min(1).max(500);
export const descriptionSchema = z.string();
export const prioritySchema = z.number().int().min(1).max(4);
export const commentBodySchema = z.string().min(1);
export const summarySchema = z.string().min(1);
export const blockReasonSchema = z.string().min(1);
export const featureTitleSchema = z
  .string()
  .min(1)
  .max(FEATURE_TITLE_MAX_LENGTH);
export const featureStatusSchema = z.enum(FEATURE_STATUSES);

export const addRelationInput = z.object({
  blocked: issueKeySchema,
  blocking: issueKeySchema,
});
export const claimNextInput = z.object({
  project: projectSchema.optional(),
});
export const commentInput = z.object({
  key: issueKeySchema,
  body: commentBodySchema,
});
export const createFeatureInput = z.object({
  project: projectSchema,
  title: featureTitleSchema,
  description: descriptionSchema.optional(),
});
export const createIssueInput = z.object({
  project: projectSchema,
  title: titleSchema,
  description: descriptionSchema.optional(),
  priority: prioritySchema.optional(),
  parent: issueKeySchema.optional(),
});
export const getIssueInput = z.object({
  key: issueKeySchema,
});
export const listFeaturesInput = z.object({
  project: projectSchema,
  status: featureStatusSchema.optional(),
});
export const listReadyInput = z.object({
  project: projectSchema.optional(),
});
export const markBlockedInput = z.object({
  key: issueKeySchema,
  reason: blockReasonSchema,
});
export const releaseClaimInput = z.object({
  key: issueKeySchema,
});
export const removeRelationInput = z.object({
  blocked: issueKeySchema,
  blocking: issueKeySchema,
});
export const submitForReviewInput = z.object({
  key: issueKeySchema,
  summary: summarySchema,
});

export type AddRelationInput = z.infer<typeof addRelationInput>;
export type ClaimNextInput = z.infer<typeof claimNextInput>;
export type CommentInput = z.infer<typeof commentInput>;
export type CreateFeatureInput = z.infer<typeof createFeatureInput>;
export type CreateIssueInput = z.infer<typeof createIssueInput>;
export type GetIssueInput = z.infer<typeof getIssueInput>;
export type ListFeaturesInput = z.infer<typeof listFeaturesInput>;
export type ListReadyInput = z.infer<typeof listReadyInput>;
export type MarkBlockedInput = z.infer<typeof markBlockedInput>;
export type ReleaseClaimInput = z.infer<typeof releaseClaimInput>;
export type RemoveRelationInput = z.infer<typeof removeRelationInput>;
export type SubmitForReviewInput = z.infer<typeof submitForReviewInput>;

export interface ToolDeps {
  /** Ports bound to the same database, for the application modules. */
  ports: Ports;
  /** Resolves the authenticated agent name, or throws `not_authenticated`. */
  resolveAgent(): Promise<string>;
}

export function textResult<T>(payload: T): CallToolResult {
  return {
    content: [{ type: "text", text: JSON.stringify(payload, null, 2) }],
  };
}

export function errorResult(error: ServiceError): CallToolResult {
  return {
    content: [{ type: "text", text: `${error.code}: ${error.message}` }],
    isError: true,
  };
}

/**
 * Runs a tool body, rendering `ServiceError` as an `isError` text result.
 * Anything else is a bug and is rethrown for the transport to report.
 */
export async function runTool<T>(fn: () => Promise<T>): Promise<CallToolResult> {
  try {
    return textResult(await fn());
  } catch (error) {
    if (error instanceof ServiceError) {
      return errorResult(error);
    }
    throw error;
  }
}

export async function addRelation(deps: ToolDeps, input: AddRelationInput) {
  const agent = await deps.resolveAgent();
  return addRelationService(deps.ports, {
    blocked: input.blocked,
    blocking: input.blocking,
    actor: "agent",
    agent,
  });
}

export async function claimNext(deps: ToolDeps, input: ClaimNextInput) {
  const agent = await deps.resolveAgent();
  const issue = await claimNextService(
    deps.ports,
    { project: input.project },
    agent,
  );
  return getIssueTimeline(deps.ports, issue.key, { actor: "agent", agent });
}

export async function comment(deps: ToolDeps, input: CommentInput) {
  const agent = await deps.resolveAgent();
  return commentOnIssue(deps.ports, {
    key: input.key,
    body: input.body,
    actor: "agent",
    agent,
  });
}

export async function createFeature(deps: ToolDeps, input: CreateFeatureInput) {
  const agent = await deps.resolveAgent();
  return createFeatureService(deps.ports, {
    project: input.project,
    title: input.title,
    description: input.description,
    actor: "agent",
    agent,
  });
}

export async function createIssue(deps: ToolDeps, input: CreateIssueInput) {
  await deps.resolveAgent();
  return createIssueService(deps.ports, {
    project: input.project,
    title: input.title,
    description: input.description,
    priority: input.priority,
    parent: input.parent,
    actor: "agent",
  });
}

export async function getIssue(deps: ToolDeps, input: GetIssueInput) {
  const agent = await deps.resolveAgent();
  return getIssueTimeline(deps.ports, input.key, { actor: "agent", agent });
}

export async function listFeatures(deps: ToolDeps, input: ListFeaturesInput) {
  await deps.resolveAgent();
  return {
    features: await listFeaturesService(deps.ports, {
      project: input.project,
      status: input.status,
    }),
  };
}

export async function listReady(deps: ToolDeps, input: ListReadyInput) {
  const agent = await deps.resolveAgent();
  return listReadyService(
    deps.ports,
    { project: input.project },
    { actor: "agent", agent },
  );
}

export async function markBlocked(deps: ToolDeps, input: MarkBlockedInput) {
  const agent = await deps.resolveAgent();
  return blockIssue(deps.ports, {
    key: input.key,
    agent,
    reason: input.reason,
  });
}

export async function releaseClaim(deps: ToolDeps, input: ReleaseClaimInput) {
  const agent = await deps.resolveAgent();
  return releaseClaimService(deps.ports, { key: input.key, agent });
}

export async function removeRelation(
  deps: ToolDeps,
  input: RemoveRelationInput,
) {
  const agent = await deps.resolveAgent();
  return removeRelationService(deps.ports, {
    blocked: input.blocked,
    blocking: input.blocking,
    actor: "agent",
    agent,
  });
}

export async function submitForReview(
  deps: ToolDeps,
  input: SubmitForReviewInput,
) {
  const agent = await deps.resolveAgent();
  return submitForReviewService(deps.ports, {
    key: input.key,
    agent,
    summary: input.summary,
  });
}
