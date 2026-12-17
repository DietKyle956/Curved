// Ports the web application talks to. Adapters under web/src/adapters/
// implement them; the composition entrypoint (web/src/main.tsx) wires them.

import type { Route } from "../domain/routes.ts";
import type {
  Actor,
  FeatureStatus,
  Issue,
  IssueEvent,
  IssueTimeline,
  NewFeatureInput,
  NewProjectInput,
  PasskeySummary,
  Project,
  ProjectFeature,
  ProjectList,
  ProjectPatch,
  ReadyQueue,
  Status,
} from "../domain/types.ts";

export interface IssuesChangedOptions {
  enabled: boolean;
  projectId: number | null;
  onChange: (projectId: number) => void;
}

export interface ApiPort {
  me(): Promise<{ actor: Actor }>;
  signIn(token: string): Promise<{ actor: Actor }>;
  signOut(): Promise<void>;
  projects(): Promise<ProjectList>;
  project(key: string): Promise<{ project: Project }>;
  createProject(input: NewProjectInput): Promise<{ project: Project }>;
  updateProject(key: string, patch: ProjectPatch): Promise<{ project: Project }>;
  /** Deletes the project and everything it owns; `confirmKey` must repeat the key. */
  deleteProject(key: string, confirmKey: string): Promise<void>;
  issues(project: string): Promise<{ issues: Issue[] }>;
  features(
    project: string,
    status?: FeatureStatus,
  ): Promise<{ features: ProjectFeature[] }>;
  createFeature(
    project: string,
    input: NewFeatureInput,
  ): Promise<{ feature: ProjectFeature }>;
  moveFeature(
    project: string,
    number: number,
    status: FeatureStatus,
  ): Promise<{ feature: ProjectFeature }>;
  issue(key: string): Promise<IssueTimeline>;
  ready(project: string): Promise<ReadyQueue>;
  createIssue(input: {
    project: string;
    title: string;
    description?: string;
    priority?: number;
    status?: Status;
    parent?: string;
    spec?: boolean;
    feature?: number;
  }): Promise<{ issue: Issue }>;
  updateIssue(
    key: string,
    input: {
      title?: string;
      description?: string;
      priority?: number;
      parent?: string | null;
      spec?: boolean;
      feature?: number | null;
    },
  ): Promise<{ issue: Issue }>;
  transition(key: string, to: Status, body?: string): Promise<{ issue: Issue }>;
  comment(key: string, body: string): Promise<{ event: IssueEvent }>;
  setLabels(key: string, labels: string[]): Promise<{ issue: Issue }>;
  addRelation(key: string, blocking: string): Promise<{ issue: Issue }>;
  removeRelation(key: string, blocking: string): Promise<{ issue: Issue }>;
  unblock(key: string): Promise<{ issue: Issue }>;
  passkeyAvailable(): Promise<{ available: boolean; otherDomain: number }>;
  startPasskeyRegistration(): Promise<{ challengeId: string; options: unknown }>;
  finishPasskeyRegistration(input: {
    challengeId: string;
    nickname: string;
    response: unknown;
  }): Promise<{ passkey: PasskeySummary }>;
  passkeys(): Promise<{ passkeys: PasskeySummary[] }>;
  deletePasskey(id: string): Promise<void>;
  startPasskeyLogin(): Promise<{ challengeId: string; options: unknown }>;
  finishPasskeyLogin(input: {
    challengeId: string;
    response: unknown;
  }): Promise<{ actor: Actor }>;
}

// The browser's WebAuthn ceremony. The adapter wraps @simplewebauthn/browser;
// the application only passes the server's JSON options through.
export interface PasskeyPort {
  readonly supported: boolean;
  register(options: unknown): Promise<unknown>;
  authenticate(options: unknown): Promise<unknown>;
}

// The realtime stream is consumed as a hook so it can follow React's effect
// lifecycle: the EventSource adapter implements this port.
export interface RealtimePort {
  useIssuesChanged(options: IssuesChangedOptions): void;
}

export interface NavigationPort {
  /**
   * A call-time read of the route already applied to the address bar, not a
   * render-time snapshot: callbacks such as the new-issue close run after a
   * navigation but before React commits. Adapters must update it synchronously
   * in `navigate` and in the `popstate` handler.
   */
  route: Route;
  navigate(path: string, options?: { replace?: boolean }): void;
}
