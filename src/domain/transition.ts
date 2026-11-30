import { SPEC_TRANSITIONS } from "./spec.ts";
import { STATUSES } from "./status.ts";
import type { Status } from "./status.ts";

/**
 * Legal status edges. This is the whole graph; no adapter may add an edge.
 */
export const TRANSITIONS: Readonly<Record<Status, readonly Status[]>> = {
  backlog: ["todo"],
  todo: ["backlog", "in_progress"],
  in_progress: ["todo", "in_review"],
  in_review: ["done", "in_progress"],
  done: ["todo"],
};

export type StatusEdge = readonly [Status, Status];

/** Every legal regular edge, used to build the actor matrix. */
export const LEGAL_EDGES: readonly StatusEdge[] = STATUSES.flatMap((from) =>
  TRANSITIONS[from].map((to) => [from, to] as const),
);

/** Every legal spec edge, used to build the spec actor matrix. */
export const SPEC_LEGAL_EDGES: readonly StatusEdge[] = STATUSES.flatMap((from) =>
  SPEC_TRANSITIONS[from].map((to) => [from, to] as const),
);

/** The status graph for an issue kind. */
export function transitionsFor(
  isSpec: boolean,
): Readonly<Record<Status, readonly Status[]>> {
  return isSpec ? SPEC_TRANSITIONS : TRANSITIONS;
}

export function isLegalTransition(
  from: Status,
  to: Status,
  isSpec = false,
): boolean {
  return transitionsFor(isSpec)[from].includes(to);
}
