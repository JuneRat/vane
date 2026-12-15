import type { KeyboardEvent, ReactNode } from "react";

export type TabItem = [string, string] | [string, string, ReactNode];

function moveTab(e: KeyboardEvent<HTMLDivElement>, items: TabItem[], onChange: (value: string) => void) {
  if (e.altKey || e.ctrlKey || e.metaKey || !items.length) return;
  const group = e.currentTarget;
  const index = Array.from(group.children).indexOf(e.target as Element);
  if (index < 0) return;
  const last = items.length - 1;
  const targets: Record<string, number> = {
    ArrowRight: index === last ? 0 : index + 1,
    ArrowLeft: index === 0 ? last : index - 1,
    Home: 0, End: last,
  };
  if (!Object.hasOwn(targets, e.key)) return;
  e.preventDefault();
  const next = targets[e.key];
  const label = group.getAttribute("aria-label");
  (group.children[next] as HTMLElement).focus();
  if (next === index) return;
  onChange(items[next][0]);
  // Routing can replace the entire tab list. Never steal focus from a confirmation dialog.
  requestAnimationFrame(() => {
    if (group.isConnected || document.activeElement !== document.body || !label) return;
    const replacement = Array.from(document.querySelectorAll('[role="tablist"]'))
      .find(node => node.getAttribute("aria-label") === label);
    replacement?.querySelector<HTMLElement>('[aria-selected="true"]')?.focus();
  });
}

export function Tabs({
  label,
  items,
  value,
  onChange,
}: {
  label: string;
  items: TabItem[];
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <div
      role="tablist"
      aria-label={label}
      className="flex min-w-0 max-w-full gap-1 overflow-x-auto border-b border-line"
      onKeyDown={(e) => moveTab(e, items, onChange)}
    >
      {items.map(([id, label, badge]) => (
        <button
          className="relative inline-flex cursor-pointer items-center gap-2 border-0 border-b-2 border-transparent bg-transparent px-3 py-2.5 text-[13px] font-medium whitespace-nowrap text-muted transition-colors hover:text-ink aria-selected:border-accent aria-selected:font-semibold aria-selected:text-accent focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-accent"
          key={id}
          type="button"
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
      onKeyDown={(e) => moveTab(e, items, onChange)}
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
