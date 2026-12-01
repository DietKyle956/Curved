import { useEffect, useState } from "react";
import type { KeyboardEvent, ReactElement } from "react";
import { Markdown } from "./Markdown.tsx";

export function MarkdownField({
  id,
  value,
  onChange,
  testId,
  placeholder,
  className = "",
  rows,
  maxLength,
  autoFocus = false,
  onKeyDown,
}: {
  id: string;
  value: string;
  onChange: (value: string) => void;
  testId: string;
  placeholder?: string;
  className?: string;
  rows?: number;
  maxLength?: number;
  autoFocus?: boolean;
  onKeyDown?: (event: KeyboardEvent<HTMLElement>) => void;
}): ReactElement {
  const [preview, setPreview] = useState(false);
  const hasContent = value.trim().length > 0;

  useEffect(() => {
    if (!hasContent) {
      setPreview(false);
    }
  }, [hasContent]);

  return (
    <div className="flex flex-col" onKeyDown={onKeyDown}>
      <div className="mb-1.5 flex items-center justify-between gap-2">
        <span className="font-mono text-[9.5px] text-fg-muted">Markdown</span>
        <button
          type="button"
          data-testid={`${testId}-preview-toggle`}
          aria-pressed={preview}
          onClick={() => {
            setPreview((current) => !current);
          }}
          className="font-mono text-[9.5px] text-fg-muted transition-colors duration-150 hover:text-spice"
        >
          {preview ? "write" : "preview"}
        </button>
      </div>
      {preview ? (
        <div
          data-testid={`${testId}-preview`}
          className={`markdown field-input ${className}`.trim()}
          role="region"
          aria-label="Markdown preview"
          tabIndex={0}
        >
          <Markdown source={value} />
          {hasContent ? null : (
            <p className="text-[12px] text-fg-muted">Nothing to preview.</p>
          )}
        </div>
      ) : (
        <textarea
          id={id}
          data-testid={testId}
          value={value}
          onChange={(event) => {
            onChange(event.target.value);
          }}
          placeholder={placeholder}
          className={`field-input ${className}`.trim()}
          rows={rows}
          maxLength={maxLength}
          autoFocus={autoFocus}
        />
      )}
    </div>
  );
}
