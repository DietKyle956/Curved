import { useEffect, useState } from "react";
import type { FormEvent } from "react";

import type { NewFeatureInput } from "../domain/types.ts";
import { Dialog } from "./Dialog.tsx";
import { Button, Field } from "./ui.tsx";

export function FeatureDialog({
  open,
  onClose,
  onSave,
}: {
  open: boolean;
  onClose: () => void;
  onSave: (input: NewFeatureInput) => Promise<boolean>;
}) {
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!open) {
      return;
    }
    setTitle("");
    setDescription("");
    setError(null);
    setSaving(false);
  }, [open]);

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    const trimmedTitle = title.trim();
    if (trimmedTitle.length === 0) {
      setError("Feature title must not be empty.");
      return;
    }
    setSaving(true);
    setError(null);
    let ok = false;
    try {
      ok = await onSave({ title: trimmedTitle, description });
    } catch {
      setSaving(false);
      setError("Could not save the feature.");
      return;
    }
    setSaving(false);
    if (ok) {
      onClose();
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="New feature"
      description="Features are numbered automatically in plan order."
      size="md"
    >
      <form
        data-testid="feature-dialog"
        onSubmit={(event) => void submit(event)}
        className="flex flex-col gap-3.5"
      >
        <Field label="Title" error={error ?? undefined}>
          {(id) => (
            <input
              id={id}
              data-testid="feature-title"
              value={title}
              onChange={(event) => {
                setTitle(event.target.value);
                setError(null);
              }}
              className="field-input"
              placeholder="What does this feature deliver?"
              maxLength={200}
              autoFocus
            />
          )}
        </Field>

        <Field
          label="Description"
          hint="Optional. Plan detail, scope, or acceptance notes."
        >
          {(id) => (
            <textarea
              id={id}
              data-testid="feature-description"
              value={description}
              onChange={(event) => {
                setDescription(event.target.value);
              }}
              className="field-input min-h-24 resize-y leading-relaxed"
              placeholder="What is in scope, and what is not?"
              maxLength={20000}
            />
          )}
        </Field>

        <div className="flex items-center justify-end gap-2 pt-1">
          <Button variant="ghost" size="md" onClick={onClose} disabled={saving}>
            Cancel
          </Button>
          <Button
            variant="primary"
            size="md"
            type="submit"
            data-testid="feature-save"
            loading={saving}
            disabled={saving}
          >
            Add feature
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
