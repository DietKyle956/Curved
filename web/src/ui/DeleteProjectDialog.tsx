import { useEffect, useState } from "react";
import type { FormEvent } from "react";

import { isApplicationError } from "../application/errors.ts";
import type { Project } from "../domain/types.ts";
import { Dialog } from "./Dialog.tsx";
import { Button, Field } from "./ui.tsx";

export function DeleteProjectDialog({
  project,
  onClose,
  onDelete,
}: {
  project: Project | null;
  onClose: () => void;
  onDelete: (key: string) => Promise<boolean>;
}) {
  const [confirmKey, setConfirmKey] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);

  useEffect(() => {
    setConfirmKey("");
    setError(null);
    setDeleting(false);
  }, [project]);

  const matched =
    project !== null && confirmKey.trim().toUpperCase() === project.key;

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (project === null) {
      return;
    }
    if (!matched) {
      setError(`Type ${project.key} to confirm.`);
      return;
    }
    setDeleting(true);
    setError(null);
    let ok = false;
    try {
      ok = await onDelete(project.key);
    } catch (caught) {
      setDeleting(false);
      setError(
        isApplicationError(caught)
          ? caught.message
          : "Could not delete the project.",
      );
      return;
    }
    setDeleting(false);
    if (ok) {
      onClose();
    }
  }

  return (
    <Dialog
      open={project !== null}
      onClose={onClose}
      title={project === null ? "Delete project" : `Delete ${project.key}?`}
      description="Deleting removes the project, its issues, their timeline history, its labels, and its blocking relations. There is no restore."
      size="sm"
    >
      <form
        data-testid="delete-project-dialog"
        onSubmit={(event) => void submit(event)}
        className="flex flex-col gap-3.5"
      >
        <p className="text-[11.5px] leading-relaxed text-fg-secondary">
          {project === null
            ? ""
            : `${project.progress.total} issue${project.progress.total === 1 ? "" : "s"} and their history will be deleted.`}
        </p>

        <Field label={`Type ${project?.key ?? "the key"} to confirm`}>
          {(id) => (
            <input
              id={id}
              data-testid="delete-project-confirm"
              value={confirmKey}
              onChange={(event) => {
                setConfirmKey(event.target.value.toUpperCase());
                setError(null);
              }}
              className="field-input font-mono tracking-[0.08em] uppercase"
              placeholder={project?.key ?? ""}
              maxLength={10}
              autoFocus
            />
          )}
        </Field>

        {error !== null ? (
          <p className="rounded-ui border border-storm/35 bg-storm/10 px-3 py-2 text-[11.5px] leading-snug text-storm">
            {error}
          </p>
        ) : null}

        <div className="flex items-center justify-end gap-2 pt-1">
          <Button variant="ghost" size="md" onClick={onClose} disabled={deleting}>
            Cancel
          </Button>
          <Button
            type="submit"
            variant="danger"
            size="md"
            loading={deleting}
            disabled={!matched}
            data-testid="delete-project-confirm-submit"
          >
            Delete project
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
