import type { ReactNode } from "react";
import { Button } from "./Button";

export function FilterBar({children}:{children:ReactNode}) {
  return <div className="flex flex-wrap items-center gap-3">{children}</div>;
}

export function PathChip({path}:{path:string}) {
  return <code className="inline-block max-w-full rounded-md bg-subtle px-2 py-1 text-xs text-secondary wrap-anywhere">{path}</code>;
}

export function Pagination({previous,next,nextLabel="下一页"}:{
  previous?:()=>void; next?:()=>void; nextLabel?:string;
}) {
  return <>
    <Button variant="secondary" size="sm" disabled={!previous} onClick={previous}>上一页</Button>
    <Button variant="secondary" size="sm" disabled={!next} onClick={next}>{nextLabel}</Button>
  </>;
}
