import type { ReactNode } from "react";

export function Card({
  title,
  description,
  actions,
  className = "",
  flush = false,
  children,
}: {
  title?: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  className?: string;
  flush?: boolean;
  children: ReactNode;
}) {
  return (
    <section
      className={`min-w-0 rounded-2xl border border-line bg-surface shadow-panel ${className}`}
    >
      {(title || actions) && (
        <div className="flex flex-wrap items-start justify-between gap-3 border-b border-line px-4 py-3.5 md:flex-nowrap md:items-center md:px-5">
          <div className="min-w-0">
            {title && (
              <h2 className="text-[15px] md:text-base leading-snug font-semibold tracking-[-0.01em] text-ink">
                {title}
              </h2>
            )}
            {description && (
              <p className="mt-1 text-xs leading-relaxed wrap-anywhere text-muted">
                {description}
              </p>
            )}
          </div>
          {actions && (
            <div className="flex max-w-full flex-wrap items-center gap-2 md:shrink-0">
              {actions}
            </div>
          )}
        </div>
      )}
      <div className={`min-w-0 ${flush ? "" : "p-4 md:p-5"}`}>{children}</div>
    </section>
  );
}
