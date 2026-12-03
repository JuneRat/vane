import type { ReactNode } from "react";
export const toneClasses = {
  neutral: "text-muted",
  good: "text-good",
  warn: "text-warn",
  danger: "text-danger",
  info: "text-info",
} as const;
export type Tone = keyof typeof toneClasses;
export function Badge({
  children,
  tone = "neutral",
}: {
  children: ReactNode;
  tone?: Tone;
}) {
  return (
    <span
      className={`inline-flex items-center rounded-[5px] bg-canvas px-2 py-[3px] text-[11px] leading-normal font-semibold whitespace-nowrap ${toneClasses[tone]}`}
    >
      {children}
    </span>
  );
}
