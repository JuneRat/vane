import type { ProgressHTMLAttributes } from "react";
// Native progress stays compatible with style-src 'self'; no inline width.
export function Progress(props: ProgressHTMLAttributes<HTMLProgressElement>) {
  return (
    <progress
      {...props}
      className="h-[7px] w-full appearance-none overflow-hidden rounded-lg border-0 bg-canvas [&::-webkit-progress-bar]:bg-canvas [&::-webkit-progress-value]:rounded-lg [&::-webkit-progress-value]:bg-accent [&::-moz-progress-bar]:bg-accent"
    />
  );
}
