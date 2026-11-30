// Single contract for a project's numbered feature list (F1, F2, ...). The
// three-state matrix is closed: a feature only moves along these edges, and
// the service layer is the only place that decides who may move it.

export const FEATURE_STATUSES = ["planned", "in_progress", "done"] as const;
export type FeatureStatus = (typeof FEATURE_STATUSES)[number];

export const DEFAULT_FEATURE_STATUS: FeatureStatus = "planned";

export function isFeatureStatus(value: string): value is FeatureStatus {
  return (FEATURE_STATUSES as readonly string[]).includes(value);
}

export const FEATURE_TRANSITIONS: Readonly<
  Record<FeatureStatus, readonly FeatureStatus[]>
> = {
  planned: ["in_progress"],
  in_progress: ["planned", "done"],
  done: ["in_progress"],
};

export function isLegalFeatureTransition(
  from: FeatureStatus,
  to: FeatureStatus,
): boolean {
  return FEATURE_TRANSITIONS[from].includes(to);
}

export function allowedFeatureTransitions(
  from: FeatureStatus,
): readonly FeatureStatus[] {
  return FEATURE_TRANSITIONS[from];
}
