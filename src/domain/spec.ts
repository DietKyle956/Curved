import type { Status } from "./status.ts";
import type { IssueRef } from "./types.ts";

/**
 * Spec issues use a three-status graph: no backlog and no review. Every edge
 * is human-only; the actor matrix enforces that separately.
 */
export const SPEC_TRANSITIONS: Readonly<Record<Status, readonly Status[]>> = {
  backlog: [],
  todo: ["in_progress"],
  in_progress: ["todo", "done"],
  in_review: [],
  done: ["todo"],
};

/** Keys of the direct children that keep a spec out of Done. */
export function unfinishedChildren(
  children: readonly Pick<IssueRef, "key" | "status">[],
): string[] {
  return children
    .filter((child) => child.status !== "done")
    .map((child) => child.key);
}

/** A sealed spec rejects new children and the reopening of any child. */
export function isSealedSpec(parent: {
  isSpec: boolean;
  status: Status;
}): boolean {
  return parent.isSpec && parent.status === "done";
}
