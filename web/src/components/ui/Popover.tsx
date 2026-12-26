import { useId, type ReactNode } from "react";

// Native popovers support outside clicks and Escape. Scope the anchor to this trigger.
export function Popover({ label, trigger, children, tooltip = false }: {
  label: string;
  trigger: ReactNode;
  children: ReactNode;
  tooltip?: boolean;
}) {
  const id = useId();
  return (
    <span className="inline-flex items-center [anchor-scope:--trigger]">
      <button type="button" aria-label={label} popoverTarget={id}
        aria-describedby={tooltip ? id : undefined}
        className={`[anchor-name:--trigger] inline-flex items-center justify-center text-muted hover:bg-subtle hover:text-ink ${tooltip ? "size-6 cursor-help rounded-full" : "min-h-9 min-w-9 cursor-pointer rounded-lg px-2"}`}>
        {trigger}
      </button>
      <span id={id} popover="auto" role={tooltip ? "tooltip" : "group"} aria-label={tooltip ? undefined : label}
        className="[position-anchor:--trigger] fixed inset-0 m-auto max-h-[60dvh] w-max max-w-[min(22rem,calc(100vw-2rem))] overflow-auto rounded-xl border border-line bg-surface p-3 text-left text-sm leading-relaxed font-normal wrap-anywhere text-secondary shadow-float supports-[top:anchor(bottom)]:inset-auto supports-[top:anchor(bottom)]:top-[anchor(bottom)] supports-[top:anchor(bottom)]:left-[clamp(1rem,anchor(left),max(1rem,100vw-23rem))] supports-[top:anchor(bottom)]:my-2 [position-try-fallbacks:flip-block]">
        {children}
      </span>
    </span>
  );
}

export function DropdownMenu({ label, trigger, items }: {
  label: string;
  trigger: ReactNode;
  items: { label: string; run: () => void; disabled?: boolean }[];
}) {
  return (
    <Popover label={label} trigger={trigger}>
      <span className="grid min-w-36 gap-1">
        {items.map(item => (
          <button type="button" key={item.label} disabled={item.disabled}
            className="cursor-pointer rounded-lg px-3 py-2 text-left text-ink hover:bg-subtle disabled:opacity-50"
            onClick={event => {
              event.currentTarget.closest<HTMLElement>("[popover]")?.hidePopover();
              item.run();
            }}>
            {item.label}
          </button>
        ))}
      </span>
    </Popover>
  );
}
