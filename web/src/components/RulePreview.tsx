import type { ReactNode } from "react";
import { Button } from "./ui/Button";
import { FlaskConical } from "lucide-react";

export function RulePreview({
  title,
  description,
  busy,
  error,
  run,
  children,
}: {
  title: string;
  description: string;
  busy: boolean;
  error?: string;
  run: () => void;
  children: ReactNode;
}) {
  return (
    <fieldset
      className="my-4 min-w-0 space-y-3 rounded-xl border border-dashed border-line-strong bg-subtle/40 p-4"
      onKeyDown={(event) => {
        // Sample inputs live inside a save form; Enter must not save the draft.
        if (event.key === "Enter" && event.target instanceof HTMLInputElement)
          event.preventDefault();
      }}
    >
      <legend className="inline-flex items-center gap-1.5 px-2 text-xs font-semibold text-ink">
        <FlaskConical size={13} className="text-accent" />
        {title}
      </legend>
      <p className="text-xs text-muted">{description}</p>
      {children}
      <div className="flex flex-wrap items-center gap-3 pt-1">
        <Button type="button" variant="secondary" size="sm" loading={busy} onClick={run}>
          {title}
        </Button>
      </div>
      {error && (
        <p role="alert" className="text-xs wrap-anywhere text-danger">
          {error}
        </p>
      )}
    </fieldset>
  );
}
