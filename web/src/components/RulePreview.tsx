import type { ReactNode } from "react";
import { Button } from "./ui/Button";

export function RulePreview({ title, description, busy, error, run, children }: {
  title: string; description: string; busy: boolean; error?: string; run: () => void; children: ReactNode;
}) {
  return <fieldset className="my-4 min-w-0 space-y-3 rounded-lg border border-line p-4" onKeyDown={(event) => {
    // Sample inputs live inside a save form; Enter must not save the draft.
    if (event.key === "Enter" && event.target instanceof HTMLInputElement) event.preventDefault();
  }}>
    <legend className="px-2 font-semibold text-ink">{title}</legend>
    <p className="text-sm text-muted">{description}</p>
    {children}
    <Button type="button" variant="secondary" loading={busy} onClick={run}>{title}</Button>
    {error && <p role="alert" className="wrap-anywhere text-warn">{error}</p>}
  </fieldset>;
}
