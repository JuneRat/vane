import type {
  ComponentPropsWithRef,
  LabelHTMLAttributes,
  HTMLAttributes,
  SelectHTMLAttributes,
  TextareaHTMLAttributes,
} from "react";
const control =
  "w-full min-w-0 rounded-md border border-line bg-surface px-[11px] py-[9px] text-ink outline-none focus:border-accent focus:ring-2 focus:ring-accent-soft disabled:cursor-not-allowed disabled:opacity-50";
export function Input({
  className = "",
  type,
  ...props
}: ComponentPropsWithRef<"input">) {
  return (
    <input
      {...props}
      type={type}
      className={`${type === "checkbox" ? "size-4 shrink-0 accent-accent focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent disabled:cursor-not-allowed disabled:opacity-50" : control} ${className}`}
    />
  );
}
export function Select({
  className = "",
  ...props
}: SelectHTMLAttributes<HTMLSelectElement>) {
  return <select {...props} className={`${control} ${className}`} />;
}
export function Textarea({
  className = "",
  ...props
}: TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return (
    <textarea
      {...props}
      className={`${control} min-h-[90px] resize-y ${className}`}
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
      className={`${inline ? "my-3.5 flex-row items-center gap-[9px]" : "flex-col gap-1.5"} flex self-start text-sm font-medium text-muted ${className}`}
    />
  );
}
export function FieldGrid({
  className = "",
  ...props
}: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      {...props}
      className={`my-3.5 grid grid-cols-1 items-start gap-3.5 md:grid-cols-2 md:gap-5 ${className}`}
    />
  );
}
