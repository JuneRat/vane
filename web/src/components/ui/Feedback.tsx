import type { ReactNode } from "react";
import { CircleAlert } from "lucide-react";

export function Alert({ children }: { children: ReactNode }) {
  return (
    <div role="alert" className="flex items-start gap-2 rounded-xl border border-danger-line bg-danger-soft px-3 py-2 text-sm text-danger">
      <CircleAlert className="mt-0.5 shrink-0" size={16} />
      <div className="min-w-0 wrap-anywhere">{children}</div>
    </div>
  );
}

export function Skeleton({ label, embedded=false }: { label: string; embedded?:boolean }) {
  return (
    <div role="status" className={embedded ? "space-y-4 p-4" : "space-y-4 rounded-2xl border border-line bg-surface p-5"}>
      <span className="text-sm text-muted">{label}</span>
      <div aria-hidden="true" className="space-y-3 motion-safe:animate-pulse">
        <div className="h-4 w-2/3 rounded bg-subtle" />
        <div className="h-4 rounded bg-subtle" />
        <div className="h-4 w-1/2 rounded bg-subtle" />
      </div>
    </div>
  );
}
