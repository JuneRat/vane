import type { ReactNode } from "react";

export function DataList({
  items,
  layout = "compact",
}: {
  items: [string, ReactNode][];
  layout?: "compact" | "wide";
}) {
  return (
    <dl
      className={`grid gap-x-5 gap-y-3 ${
        layout === "wide"
          ? "grid-cols-1 sm:grid-cols-2 lg:grid-cols-3"
          : "grid-cols-[repeat(auto-fit,minmax(132px,1fr))]"
      }`}
    >
      {items.map(([label, value]) => (
        <div className="min-w-0" key={label}>
          <dt className="text-[11px] font-medium text-muted">{label}</dt>
          <dd className="mt-1 text-[13px] font-medium text-ink tabular-nums wrap-anywhere">
            {value}
          </dd>
        </div>
      ))}
    </dl>
  );
}
