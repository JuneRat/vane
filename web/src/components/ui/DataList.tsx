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
      className={`my-[18px] grid gap-4 ${layout === "wide" ? "grid-cols-1 md:grid-cols-2 lg:grid-cols-3" : "grid-cols-[repeat(auto-fit,minmax(130px,1fr))]"}`}
    >
      {items.map(([label, value]) => (
        <div className="min-w-0" key={label}>
          <dt className="text-xs text-muted">{label}</dt>
          <dd className="my-1 text-[15px] wrap-anywhere">{value}</dd>
        </div>
      ))}
    </dl>
  );
}
