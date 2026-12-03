import type { AnchorHTMLAttributes, ButtonHTMLAttributes } from "react";
import { LoaderCircle } from "lucide-react";

const variants = {
  primary: "border-transparent bg-accent text-surface",
  secondary: "border-line bg-surface text-ink",
  ghost: "border-transparent bg-transparent text-muted",
  danger: "border-danger bg-surface text-danger",
} as const;
type Variant = keyof typeof variants;
const base =
  "inline-flex max-w-full items-center justify-center gap-2 rounded-[7px] border px-4 py-2 font-semibold whitespace-nowrap no-underline transition-colors hover:brightness-95 hover:no-underline cursor-pointer disabled:cursor-not-allowed disabled:opacity-50 focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent max-md:px-2.5 max-md:py-[7px] max-md:text-xs";
export function Button({
  loading,
  variant = "primary",
  className = "",
  children,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  loading?: boolean;
  variant?: Variant;
}) {
  return (
    <button
      {...props}
      disabled={props.disabled || loading}
      aria-busy={loading || undefined}
      className={`${base} ${variants[variant]} ${className}`}
    >
      {loading && <LoaderCircle className="shrink-0 animate-spin" size={16} />}{" "}
      {children}
    </button>
  );
}
export function ButtonLink({
  variant = "ghost",
  className = "",
  ...props
}: AnchorHTMLAttributes<HTMLAnchorElement> & { variant?: Variant }) {
  return (
    <a {...props} className={`${base} ${variants[variant]} ${className}`} />
  );
}
