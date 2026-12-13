import type {
  ActorType,
  EventKind,
  FeatureStatus,
  Priority,
  ProjectStatus,
  Status,
} from "./contract.generated.ts";

export type { ActorType, EventKind, FeatureStatus, Priority, ProjectStatus, Status };

export interface Actor {
  type: ActorType;
  name: string | null;
}

export interface Project {
  id: number;
  key: string;
  name: string;
  summary: string;
  description: string;
  status: ProjectStatus;
  priority: Priority | null;
  startDate: string | null;
  targetDate: string | null;
  archivedAt: string | null;
  nextNumber: number;
  createdAt: string;
  updatedAt: string;
  progress: ProjectProgress;
}

export interface ProjectProgress {
  total: number;
  done: number;
  byStatus: Record<Status, number>;
}

export interface NewProjectInput {
  key: string;
  name: string;
  summary?: string;
  description?: string;
  status?: ProjectStatus;
  priority?: Priority | null;
  startDate?: string | null;
  targetDate?: string | null;
}

export interface ProjectPatch {
  name?: string;
  summary?: string;
  description?: string;
  status?: ProjectStatus;
  priority?: Priority | null;
  startDate?: string | null;
  targetDate?: string | null;
  archived?: boolean;
}

export interface Issue {
  id: number;
  key: string;
  projectId: number;
  projectKey: string;
  number: number;
  title: string;
  description: string;
  status: Status;
  isSpec: boolean;
  allowedTransitions: Status[];
  priority: Priority;
  parentId: number | null;
  parentKey: string | null;
  blockedReason: string | null;
  claimedBy: string | null;
  labels: string[];
  relations: { blocks: string[]; blockedBy: string[] };
  /** Absent from the payload entirely when the issue has no linked feature. */
  feature?: IssueFeature | null;
  createdAt: string;
  updatedAt: string;
}

/** The feature an issue is related to, as carried on the issue payload. */
export interface IssueFeature {
  number: number;
  title: string;
  status: FeatureStatus;
}

export interface IssueRef {
  key: string;
  title: string;
  status: Status;
}

export interface IssueEvent {
  id: number;
  issueId: number;
  kind: EventKind;
  actorType: ActorType;
  fromStatus: Status | null;
  toStatus: Status | null;
  body: string | null;
  createdAt: string;
}

export interface IssueTimeline {
  issue: Issue;
  events: IssueEvent[];
  children: IssueRef[];
}

export interface ReadyQueue {
  ready: Issue[];
  /** One active claim key per occupied project; empty when the reader is idle. */
  busy: string[];
}

export interface ProjectList {
  projects: Project[];
}

export interface PasskeySummary {
  id: string;
  nickname: string;
  deviceType: "singleDevice" | "multiDevice";
  backedUp: boolean;
  createdAt: string;
  lastUsedAt: string | null;
  rpId: string | null;
  usable: boolean;
}

export interface NewIssueInput {
  title: string;
  description: string;
  priority: Priority;
  status: Status;
  spec?: boolean;
  labels: string[];
  blocks: string[];
  blockedBy: string[];
  parent?: string;
  /** Feature number inside the same project, when creating with one. */
  feature?: number | null;
}

export interface ProjectFeature {
  id: number;
  projectId: number;
  projectKey: string;
  number: number;
  title: string;
  description: string;
  status: FeatureStatus;
  allowedTransitions: FeatureStatus[];
  createdAt: string;
  updatedAt: string;
}

export interface NewFeatureInput {
  title: string;
  description: string;
}

export type ToastKind = "success" | "error" | "info";

export interface ToastItem {
  id: number;
  kind: ToastKind;
  message: string;
}
