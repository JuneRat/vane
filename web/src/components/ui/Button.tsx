import type { AnchorHTMLAttributes, ButtonHTMLAttributes } from "react";
import { LoaderCircle } from "lucide-react";

const variants = {
  primary:
    "border-transparent bg-primary-bg text-primary-fg hover:bg-primary-hover shadow-[0_1px_2px_rgba(0,0,0,0.08)]",
  accent:
    "border-transparent bg-primary-bg text-primary-fg hover:bg-primary-hover shadow-panel",
  secondary:
    "border-line bg-surface text-ink hover:border-line-strong hover:bg-subtle",
  ghost:
    "border-transparent bg-transparent text-muted hover:bg-subtle hover:text-ink",
  danger:
    "border-danger-line bg-danger-soft text-danger hover:border-danger hover:bg-danger-solid hover:text-white",
} as const;

const sizes = {
  sm: "min-h-10 md:min-h-8 px-2.5 py-1 text-xs gap-1.5 rounded-[10px]",
  md: "min-h-11 md:min-h-9 px-3 py-1.5 text-[13px] gap-1.5 rounded-[10px]",
  lg: "min-h-12 md:min-h-10 px-4 py-1.5 text-sm gap-2 rounded-[10px]",
  icon: "size-11 md:size-9 p-0 rounded-[10px]",
} as const;

export type Variant = keyof typeof variants;
export type Size = keyof typeof sizes;

const base =
  "inline-flex max-w-full shrink-0 items-center justify-center border font-medium whitespace-normal wrap-anywhere text-center no-underline transition-colors duration-150 cursor-pointer disabled:cursor-not-allowed disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent";

export function Button({
  loading,
  variant = "primary",
  size = "md",
  className = "",
  children,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  loading?: boolean;
  variant?: Variant;
  size?: Size;
}) {
  return (
    <button
      {...props}
      disabled={props.disabled || loading}
      aria-busy={loading || undefined}
      className={`${base} ${variants[variant]} ${sizes[size]} ${className}`}
    >
      {loading && <LoaderCircle className="shrink-0 animate-spin" size={14} />}
      {children}
    </button>
  );
}

export function ButtonLink({
  variant = "secondary",
  size = "md",
  className = "",
  ...props
}: AnchorHTMLAttributes<HTMLAnchorElement> & {
  variant?: Variant;
  size?: Size;
}) {
  return (
    <a
      {...props}
      className={`${base} ${variants[variant]} ${sizes[size]} ${className}`}
    />
  );
}
