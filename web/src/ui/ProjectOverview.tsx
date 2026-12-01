import {
  Archive,
  Kanban,
  ListChecks,
  PencilSimple,
  Plus,
  Trash,
} from "@phosphor-icons/react";
import type { ReactNode } from "react";
import { useState } from "react";

import {
  STATUS_LABEL,
  STATUS_ORDER,
  absoluteTime,
  featureActionLabel,
  projectPriorityLabel,
  projectProgressPercent,
} from "../domain/presentation.ts";
import type {
  FeatureStatus,
  NewFeatureInput,
  Project,
  ProjectFeature,
} from "../domain/types.ts";
import { FeatureDialog } from "./FeatureDialog.tsx";
import { Markdown } from "./Markdown.tsx";
import { WorkspaceHeading } from "./Shell.tsx";
import {
  Button,
  EmptyState,
  FeatureStatusChip,
  ProjectStatusChip,
  Spinner,
  StatusChip,
} from "./ui.tsx";

function MetaItem({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <div className="min-w-0 border-t border-line pt-2">
      <dt className="font-mono text-[9px] tracking-[0.1em] text-fg-muted uppercase">
        {label}
      </dt>
      <dd className="mt-1 truncate text-[11.5px] text-fg-secondary">
        {children}
      </dd>
    </div>
  );
}

export function ProjectOverview({
  project,
  features,
  featuresLoading,
  featuresError,
  onOpenBoard,
  onNewIssue,
  onEdit,
  onArchive,
  onRestore,
  onDelete,
  onCreateFeature,
  onMoveFeature,
  onRetryFeatures,
}: {
  project: Project;
  features: ProjectFeature[];
  featuresLoading: boolean;
  featuresError: string | null;
  onOpenBoard: () => void;
  onNewIssue: () => void;
  onEdit: () => void;
  onArchive: () => void;
  onRestore: () => void;
  onDelete: () => void;
  onCreateFeature: (input: NewFeatureInput) => Promise<boolean>;
  onMoveFeature: (number: number, status: FeatureStatus) => Promise<boolean>;
  onRetryFeatures: () => void;
}) {
  const [featureDialogOpen, setFeatureDialogOpen] = useState(false);
  const archived = project.archivedAt !== null;
  const percent = projectProgressPercent(project.progress);
  const byStatus = project.progress.byStatus;
  const featuresDone = features.filter((feature) => feature.status === "done").length;

  return (
    <div
      data-testid="project-overview"
      className="scroll-area min-h-0 flex-1 overflow-y-auto pb-20 lg:pb-6"
    >
      <div className="px-4 py-4 sm:px-5">
        <WorkspaceHeading
          eyebrow="Project"
          title={project.name}
          body={
            project.summary.trim().length === 0 ? "No summary yet." : project.summary
          }
          actions={
            <>
              <Button
                variant="primary"
                size="md"
                onClick={onNewIssue}
                icon={<Plus className="size-3.5" weight="bold" aria-hidden="true" />}
              >
                New issue
              </Button>
              <Button
                variant="secondary"
                size="md"
                onClick={onOpenBoard}
                icon={<Kanban className="size-3.5" aria-hidden="true" />}
              >
                Open board
              </Button>
              <Button
                variant="secondary"
                size="md"
                data-testid="project-edit"
                onClick={onEdit}
                icon={<PencilSimple className="size-3.5" aria-hidden="true" />}
              >
                Edit
              </Button>
            </>
          }
        />

        {project.archivedAt === null ? null : (
          <div className="mt-4 flex flex-wrap items-center gap-2 rounded-ui border border-ember/30 bg-ember/[0.08] px-3 py-2.5">
            <Archive className="size-3.5 shrink-0 text-ember" aria-hidden="true" />
            <p className="text-[11.5px] leading-relaxed text-ember">
              Archived {absoluteTime(project.archivedAt)}. This project is
              read-only until it is restored.
            </p>
            <Button
              variant="secondary"
              size="sm"
              className="ml-auto"
              data-testid="project-restore"
              onClick={onRestore}
            >
              Restore
            </Button>
            <Button
              variant="danger"
              size="sm"
              data-testid="project-delete"
              onClick={onDelete}
              icon={<Trash className="size-3.5" aria-hidden="true" />}
            >
              Delete
            </Button>
          </div>
        )}

        <dl className="mt-5 grid grid-cols-2 gap-x-4 gap-y-3 sm:grid-cols-3 lg:grid-cols-6">
          <MetaItem label="Key">
            <span className="font-mono text-[10.5px]">{project.key}</span>
          </MetaItem>
          <MetaItem label="Status">
            <ProjectStatusChip status={project.status} />
          </MetaItem>
          <MetaItem label="Priority">{projectPriorityLabel(project.priority)}</MetaItem>
          <MetaItem label="Start">
            <span className="font-mono text-[10.5px]">
              {project.startDate ?? "None"}
            </span>
          </MetaItem>
          <MetaItem label="Target">
            <span className="font-mono text-[10.5px]">
              {project.targetDate ?? "None"}
            </span>
          </MetaItem>
          <MetaItem label="Updated">{absoluteTime(project.updatedAt)}</MetaItem>
        </dl>

        <p className="mt-2 font-mono text-[9.5px] text-fg-muted">
          Created {absoluteTime(project.createdAt)}
        </p>

        <div
          data-testid="project-progress"
          className="mt-6 rounded-ui border border-line bg-panel p-4"
        >
          <div className="flex flex-wrap items-end justify-between gap-3">
            <div>
              <p className="font-mono text-[9.5px] tracking-[0.12em] text-fg-muted uppercase">
                Progress
              </p>
              <p className="mt-1 font-mono text-[28px] leading-none text-fg">
                {percent}%
              </p>
            </div>
            <p className="font-mono text-[10px] text-fg-secondary">
              {project.progress.done}/{project.progress.total} done
            </p>
          </div>

          <div className="mt-3 h-1.5 overflow-hidden rounded-full bg-elevated">
            <div
              className="h-full rounded-full bg-spice transition-[width] duration-300"
              style={{ width: `${percent}%` }}
            />
          </div>

          <div className="mt-4 flex flex-wrap gap-2">
            {STATUS_ORDER.map((status) => (
              <span key={status} className="inline-flex items-center gap-1.5">
                <StatusChip status={status} />
                <span
                  className="font-mono text-[10px] text-fg-muted"
                  aria-label={`${STATUS_LABEL[status]}: ${byStatus[status]}`}
                >
                  {byStatus[status]}
                </span>
              </span>
            ))}
          </div>
        </div>

        <section className="mt-6 min-w-0" data-testid="project-features">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
            <h2 className="text-[12px] font-medium text-fg">Features</h2>
            <span
              data-testid="feature-count"
              className="font-mono text-[10px] text-fg-muted"
            >
              {featuresDone}/{features.length} done
            </span>
            <Button
              variant="secondary"
              size="sm"
              className="ml-auto"
              data-testid="feature-add"
              aria-label="Add feature"
              onClick={() => {
                setFeatureDialogOpen(true);
              }}
              icon={<Plus className="size-3.5" aria-hidden="true" />}
            >
              Add feature
            </Button>
          </div>

          {featuresLoading && features.length === 0 ? (
            <div className="mt-3 flex items-center gap-2 rounded-ui border border-line bg-panel px-4 py-3">
              <Spinner className="size-3.5 text-fg-muted" />
              <p className="font-mono text-[10px] text-fg-muted">
                Loading features
              </p>
            </div>
          ) : featuresError !== null ? (
            <div className="mt-3 rounded-ui border border-storm/35 bg-storm/10 px-4 py-3">
              <p className="text-[11.5px] leading-snug text-storm">
                {featuresError}
              </p>
              <Button
                variant="secondary"
                size="sm"
                className="mt-2"
                onClick={onRetryFeatures}
              >
                Retry
              </Button>
            </div>
          ) : features.length === 0 ? (
            <EmptyState
              className="mt-3 rounded-ui border border-line bg-panel"
              icon={<ListChecks className="size-4" aria-hidden="true" />}
              title="No features yet"
              body="Plan the work as a numbered list. Features become F1, F2, and so on."
            />
          ) : (
            <div className="mt-3 overflow-hidden rounded-ui border border-line bg-panel">
              {features.map((feature) => (
                <div
                  key={feature.id}
                  data-testid={`feature-${feature.number}`}
                  className="flex flex-wrap items-start gap-x-3 gap-y-2 border-t border-line px-4 py-3 [&:first-child]:border-t-0"
                >
                  <span className="mt-0.5 shrink-0 rounded-ui border border-line bg-elevated px-1.5 py-1 font-mono text-[10px] leading-none text-fg-secondary">
                    F{feature.number}
                  </span>
                  <div className="min-w-0 flex-1 basis-40">
                    <p className="text-[12.5px] leading-snug font-medium break-words text-fg">
                      {feature.title}
                    </p>
                    {feature.description.trim().length === 0 ? null : (
                      <Markdown
                        source={feature.description}
                        testId={`feature-${feature.number}-description`}
                        className="markdown-compact mt-1 max-h-12 overflow-hidden text-[11.5px] text-fg-muted"
                      />
                    )}
                  </div>
                  <FeatureStatusChip status={feature.status} className="mt-0.5" />
                  <div className="flex flex-wrap items-center gap-1.5">
                    {feature.allowedTransitions.map((to) => (
                      <Button
                        key={to}
                        variant="secondary"
                        size="sm"
                        data-testid={`feature-${feature.number}-${to}`}
                        onClick={() => {
                          void onMoveFeature(feature.number, to);
                        }}
                      >
                        {featureActionLabel(feature.status, to)}
                      </Button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="mt-6 min-w-0">
          <h2 className="text-[12px] font-medium text-fg">Description</h2>
          {project.description.trim().length === 0 ? (
            <p className="mt-2 max-w-[80ch] text-[12px] leading-relaxed break-words whitespace-pre-wrap text-fg-muted">
              No description yet.
            </p>
          ) : (
            <Markdown
              source={project.description}
              testId="project-description-body"
              className="mt-2 max-w-[80ch] text-[12px] text-fg-secondary"
            />
          )}
        </section>

        {archived ? null : (
          <section className="mt-6 flex flex-wrap items-center gap-3 border-t border-line pt-3">
            <p className="text-[10.5px] leading-relaxed text-fg-muted">
              Archive hides the project from the default list. Nothing is
              deleted.
            </p>
            <Button
              variant="danger"
              size="sm"
              className="ml-auto"
              onClick={onArchive}
              data-testid="project-archive"
              icon={<Archive className="size-3.5" aria-hidden="true" />}
            >
              Archive
            </Button>
          </section>
        )}
      </div>
      <FeatureDialog
        open={featureDialogOpen}
        onClose={() => {
          setFeatureDialogOpen(false);
        }}
        onSave={onCreateFeature}
      />
    </div>
  );
}
