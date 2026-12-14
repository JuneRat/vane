import type { ReactNode } from "react";

export type TabItem = [string, string] | [string, string, ReactNode];

export function Tabs({
  items,
  value,
  onChange,
}: {
  items: TabItem[];
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <div
      role="tablist"
      className="flex gap-1 overflow-x-auto border-b border-line"
      onKeyDown={(e) => {
        const index = items.findIndex(([id]) => id === value);
        if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
          e.preventDefault();
          const next =
            (index + (e.key === "ArrowRight" ? 1 : items.length - 1)) %
            items.length;
          onChange(items[next][0]);
          (e.currentTarget.children[next] as HTMLElement).focus();
        }
      }}
    >
      {items.map(([id, label, badge]) => (
        <button
          className="relative inline-flex cursor-pointer items-center gap-2 border-0 border-b-2 border-transparent bg-transparent px-3 py-2.5 text-[13px] font-medium whitespace-nowrap text-muted transition-colors hover:text-ink aria-selected:border-accent aria-selected:font-semibold aria-selected:text-accent focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-accent"
          key={id}
          role="tab"
          aria-selected={id === value}
          tabIndex={id === value ? 0 : -1}
          onClick={() => onChange(id)}
        >
          <span>{label}</span>
          {badge}
        </button>
      ))}
    </div>
  );
}

export function SegmentedControl({
  items,
  value,
  onChange,
  label,
  className = "",
}: {
  items: TabItem[];
  value: string;
  onChange: (value: string) => void;
  label?: string;
  className?: string;
}) {
  return (
    <div
      role="tablist"
      aria-label={label}
      className={`inline-flex max-w-full items-center gap-0.5 overflow-x-auto rounded-lg border border-line bg-subtle p-0.5 ${className}`}
      onKeyDown={(e) => {
        const index = items.findIndex(([id]) => id === value);
        if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
          e.preventDefault();
          const next =
            (index + (e.key === "ArrowRight" ? 1 : items.length - 1)) %
            items.length;
          onChange(items[next][0]);
          (e.currentTarget.children[next] as HTMLElement).focus();
        }
      }}
    >
      {items.map(([id, text, badge]) => (
        <button
          key={id}
          type="button"
          role="tab"
          aria-selected={id === value}
          tabIndex={id === value ? 0 : -1}
          onClick={() => onChange(id)}
          className="inline-flex cursor-pointer items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium whitespace-nowrap text-muted transition-all hover:text-ink aria-selected:bg-surface aria-selected:text-ink aria-selected:shadow-[0_1px_2px_rgba(0,0,0,0.06)] focus-visible:outline-2 focus-visible:outline-accent"
        >
          <span>{text}</span>
          {badge}
        </button>
      ))}
    </div>
  );
}
