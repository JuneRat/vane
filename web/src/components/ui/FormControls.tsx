import { useId, useState } from "react";
import type {
  ComponentPropsWithRef,
  LabelHTMLAttributes,
  HTMLAttributes,
  SelectHTMLAttributes,
  TextareaHTMLAttributes,
  ReactNode,
} from "react";
import { CircleHelp, Eye, EyeOff } from "lucide-react";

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

export function PasswordInput({
  className = "",
  ...props
}: Omit<ComponentPropsWithRef<"input">, "type">) {
  const [visible, setVisible] = useState(false);
  return (
    <span className="relative flex w-full min-w-0 items-center">
      <Input
        {...props}
        type={visible ? "text" : "password"}
        className={`pr-9 ${className}`}
      />
      <button
        type="button"
        aria-label={visible ? "隐藏输入内容" : "显示输入内容"}
        aria-pressed={visible}
        disabled={props.disabled}
        onClick={(e) => {
          e.preventDefault();
          setVisible((v) => !v);
        }}
        className="absolute right-1.5 inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-muted transition-colors hover:bg-subtle hover:text-ink disabled:pointer-events-none disabled:opacity-40"
      >
        {visible ? <EyeOff size={14} /> : <Eye size={14} />}
      </button>
    </span>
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
  const [open, setOpen] = useState(false);
  const id = useId();
  return (
    <span className="inline-flex items-center">
      <button type="button" aria-label="说明" aria-expanded={open} aria-controls={id}
        aria-describedby={open ? id : undefined}
        className="inline-flex size-6 cursor-help items-center justify-center rounded-full text-muted hover:text-ink focus-visible:outline-2 focus-visible:outline-accent"
        onClick={event => { event.preventDefault(); setOpen(!open); }}
        onBlur={() => setOpen(false)}
        onKeyDown={event => {
          if (event.key === "Escape" && open) {
            event.preventDefault();
            event.stopPropagation();
            setOpen(false);
          }
        }}>
        <CircleHelp size={15} />
      </button>
      <span id={id} hidden={!open} role="tooltip"
        className="fixed inset-x-4 bottom-5 z-50 mx-auto max-w-sm rounded-xl border border-line bg-surface p-4 text-sm leading-relaxed font-normal text-secondary shadow-float">
        {text}
      </span>
    </span>
  );
}
