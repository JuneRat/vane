import type { ProgressHTMLAttributes } from "react";

const toneBar = {
  accent: "[&::-webkit-progress-value]:bg-accent [&::-moz-progress-bar]:bg-accent",
  good: "[&::-webkit-progress-value]:bg-good [&::-moz-progress-bar]:bg-good",
  warn: "[&::-webkit-progress-value]:bg-warn [&::-moz-progress-bar]:bg-warn",
  danger: "[&::-webkit-progress-value]:bg-danger [&::-moz-progress-bar]:bg-danger",
} as const;

// Native progress stays compatible with style-src 'self'; no inline width.
export function Progress({
  tone = "accent",
  className = "",
  ...props
}: ProgressHTMLAttributes<HTMLProgressElement> & {
  tone?: keyof typeof toneBar;
}) {
  return (
    <progress
      {...props}
      className={`h-1.5 w-full appearance-none overflow-hidden rounded-full border-0 bg-subtle [&::-webkit-progress-bar]:bg-subtle [&::-webkit-progress-value]:rounded-full [&::-moz-progress-bar]:rounded-full ${toneBar[tone]} ${className}`}
    />
  );
}
