import type {
  ComponentPropsWithRef,
  LabelHTMLAttributes,
  HTMLAttributes,
  SelectHTMLAttributes,
  TextareaHTMLAttributes,
  ReactNode,
} from "react";
import { CircleHelp } from "lucide-react";

const control =
  "w-full min-w-0 rounded-lg border border-line-strong bg-surface px-3 py-1.5 text-base md:text-[13px] text-ink placeholder:text-muted/85 outline-none transition-colors hover:border-muted focus:border-accent focus:ring-2 focus:ring-accent-soft disabled:cursor-not-allowed disabled:bg-subtle disabled:opacity-60";

export function Input({
  className = "",
  type,
  ...props
}: ComponentPropsWithRef<"input">) {
  return (
    <input
      {...props}
      type={type}
      className={`${
        type === "checkbox"
          ? "size-4 shrink-0 cursor-pointer rounded border-line accent-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:opacity-50"
          : `${control} h-10 md:h-9`
      } ${className}`}
    />
  );
}

export function Select({
  className = "",
  ...props
}: SelectHTMLAttributes<HTMLSelectElement>) {
  return <select {...props} className={`${control} h-10 md:h-9 cursor-pointer ${className}`} />;
}

export function Textarea({
  className = "",
  ...props
}: TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return (
    <textarea
      {...props}
      className={`${control} min-h-[84px] resize-y py-2 leading-relaxed ${className}`}
    />
  );
}

export function Field({
  inline = false,
  className = "",
  ...props
}: LabelHTMLAttributes<HTMLLabelElement> & { inline?: boolean }) {
  return (
    <label
      {...props}
      className={`${
        inline
          ? "flex-row items-center gap-2 text-[13px] text-ink"
          : "min-w-0 flex-col gap-1.5 text-[13px] font-medium text-secondary"
      } flex self-start ${className}`}
    />
  );
}

export function FieldGrid({
  className = "",
  cols = 2,
  ...props
}: HTMLAttributes<HTMLDivElement> & { cols?: 2 | 3 | 4 }) {
  const grid =
    cols === 4
      ? "grid-cols-1 sm:grid-cols-2 lg:grid-cols-4"
      : cols === 3
        ? "grid-cols-1 md:grid-cols-3"
        : "grid-cols-1 md:grid-cols-2";
  return (
    <div
      {...props}
      className={`grid items-start gap-3.5 md:gap-4 ${grid} ${className}`}
    />
  );
}

export function Switch({
  checked,
  onChange,
  disabled,
  label,
  description,
  className = "",
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  label: ReactNode;
  description?: ReactNode;
  className?: string;
}) {
  return (
    <label
      className={`flex items-start justify-between gap-3 select-none ${
        disabled ? "cursor-not-allowed opacity-55" : "cursor-pointer"
      } ${className}`}
    >
      <span className="min-w-0">
        <span className="block text-[13px] font-medium text-ink">{label}</span>
        {description && (
          <span className="mt-0.5 block text-xs text-muted">{description}</span>
        )}
      </span>
      <span className="relative mt-0.5 inline-flex shrink-0 items-center">
        <input
          type="checkbox"
          role="switch"
          className="peer absolute inset-0 z-10 m-0 size-full cursor-pointer opacity-0 disabled:cursor-not-allowed"
          checked={checked}
          disabled={disabled}
          onChange={(e) => onChange(e.target.checked)}
        />
        <span className="pointer-events-none h-5 w-9 rounded-full border border-line-strong bg-subtle transition-colors peer-checked:border-accent peer-checked:bg-primary-bg peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-accent" />
        <span className="pointer-events-none absolute left-0.5 size-4 rounded-full bg-white shadow-sm transition-transform peer-checked:translate-x-4 peer-checked:bg-primary-fg" />
      </span>
    </label>
  );
}

export function HelpTip({ text }: { text: string }) {
  return (
    <span className="group relative inline-flex items-center">
      <button
        type="button"
        aria-label="说明"
        className="inline-flex size-4 cursor-help items-center justify-center rounded-full text-muted hover:text-ink focus-visible:outline-2 focus-visible:outline-accent"
      >
        <CircleHelp size={13} />
      </button>
      <span
        role="tooltip"
        className="pointer-events-none invisible absolute bottom-full left-1/2 z-40 mb-1.5 w-60 -translate-x-1/2 rounded-lg border border-line bg-surface px-2.5 py-2 text-[11px] leading-relaxed font-normal text-secondary opacity-0 shadow-float transition-opacity group-focus-within:visible group-focus-within:opacity-100 group-hover:visible group-hover:opacity-100"
      >
        {text}
      </span>
    </span>
  );
}
