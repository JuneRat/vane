import type { ReactNode } from "react";

export function TimelineStep({title, children}: {title:string; children:ReactNode}) {
  return <section aria-label={title} className="relative ml-2 min-w-0 space-y-3 border-l border-line-strong pb-5 pl-5 text-xs text-secondary last:border-transparent">
    <span aria-hidden className="absolute -left-1.5 top-1 size-3 rounded-full border-2 border-accent bg-surface"/>
    <h4 className="text-sm font-semibold text-ink">{title}</h4>
    {children}
  </section>;
}
