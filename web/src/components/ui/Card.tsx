import type { ReactNode } from "react";
export function Card({
  title,
  description,
  actions,
  children,
}: {
  title?: string;
  description?: string;
  actions?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]">
      {(title || actions) && (
        <div className="mb-[18px] flex flex-wrap items-start justify-between gap-4 md:flex-nowrap md:items-center">
          <div>
            <h2 className="text-lg font-semibold">{title}</h2>
            {description && (
              <p className="my-1 text-xs wrap-anywhere text-muted">
                {description}
              </p>
            )}
          </div>
          {actions}
        </div>
      )}
      <div className="min-w-0">{children}</div>
    </section>
  );
}
