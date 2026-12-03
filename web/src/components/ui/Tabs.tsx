export function Tabs({
  items,
  value,
  onChange,
}: {
  items: [string, string][];
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <div
      role="tablist"
      className="flex gap-[18px] overflow-x-auto border-b border-line md:gap-[22px]"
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
      {items.map(([id, label]) => (
        <button
          className="cursor-pointer border-0 border-b-2 border-transparent bg-transparent px-0.5 py-2.5 text-xs font-semibold whitespace-nowrap text-muted aria-selected:border-accent aria-selected:text-accent md:text-sm focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent"
          key={id}
          role="tab"
          aria-selected={id === value}
          tabIndex={id === value ? 0 : -1}
          onClick={() => onChange(id)}
        >
          {label}
        </button>
      ))}
    </div>
  );
}
