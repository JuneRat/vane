import { useState } from "react";
import { date, type Run, type Task } from "../api";
import { FileDrawer, type FileTarget } from "../components/domain/FileDrawer";
import { FilterBar, PathChip } from "../components/ui/ListControls";
import { Input } from "../components/ui/FormControls";
import { Card } from "../components/ui/Card";
import { Drawer } from "../components/ui/Drawer";
import { Skeleton } from "../components/ui/Feedback";
import { SegmentedControl } from "../components/ui/Tabs";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useConsole } from "../lib/console";
import { downloadStatuses, runStatuses } from "../lib/labels";
import { href } from "../lib/router";
import type { LogPage } from "./LogsPage";
import type { Recent } from "./OverviewPage";
import { executionStatuses } from "./storage/organizer";

type Entry = {
  kind: "同步入库" | "整理归档" | "播放" | "云下载";
  at: string;
  title: string;
  details: string;
  link: string;
  path?: string;
  file?: FileTarget;
};

function entries(runs: Run[], tasks: Task[], recent?: Recent, logs?: LogPage) {
  const rows: Entry[] = [];
  for (const r of runs) rows.push({
    kind: "同步入库", at: r.finished_at || r.started_at,
    title: (tasks.find(t => t.id === r.task_id)?.name || "同步目录") + " · " + (runStatuses[r.status] || "状态待核对"),
    details: "开始于 " + date(r.started_at) + (r.failed_dirs ? "，失败目录 " + r.failed_dirs + " 个" : ""),
    link: href("activity/runs", {task_id:r.task_id, run_id:r.id}),
  });
  for (const v of recent?.videos ?? []) rows.push({
    kind: "同步入库", at: v.created_at, path:v.path, title: "已登记 · " + v.path.split("/").pop()?.replace(/\.strm$/i, ""),
    details: v.library + " · 已登记播放文件，媒体库收录和客户端播放需分别核对。",
    link: href("tasks/" + v.task_id + "/sync"), file:{id:v.id,taskId:v.task_id},
  });
  for (const o of recent?.organizing ?? []) rows.push({
    kind:"整理归档", at:o.updated_at, title:o.rule + " · " + executionStatuses[o.status],
    details:"整理结果仅代表网盘操作。同步进度和媒体库刷新可在执行记录中核对。",
    link:href("storage/organizer",{execution_id:o.id}),
  });
  for (const d of recent?.downloads ?? []) rows.push({
    kind:"云下载", at:d.observed_at, title:(d.name || "云下载任务") + " · " + (downloadStatuses[d.status] ?? downloadStatuses.UNKNOWN)[0],
    details:"网盘上次返回的状态，下载完成后还需整理或同步。",
    link:href("storage/downloads",{account_id:d.account_id}),
  });
  for (const log of logs?.items ?? []) {
    if (log.kind !== "playback" && log.category !== "playback") continue;
    const status = Number(log.fields.status);
    rows.push({
      kind:"播放", at:log.at,
      title:status === 302 ? "已返回直放地址" : status >= 400 ? "播放请求失败" : "收到播放请求",
      details:"代理请求记录无法确认客户端是否成功播放。请在客户端核对画面和声音。",
      link:href("activity/logs",{kind:"playback",q:log.fields.file ? "file="+log.fields.file : ""}),
      file:log.fields.file ? {id:log.fields.file,taskId:log.fields.task_id} : undefined,
    });
  }
  return rows.sort((a,b) => Date.parse(b.at) - Date.parse(a.at));
}

export function ActivitySummary({runs,tasks,recent}:{runs:Run[];tasks:Task[];recent?:Recent}) {
  return <Card title="近期活动" actions={<a className="text-xs" href={href("activity")}>查看全部活动</a>}>
    <div className="space-y-3">
      {entries(runs,tasks,recent).slice(0,5).map((row,i) =>
        <a key={i} className="block text-xs text-secondary wrap-anywhere" href={href("activity",{kind:row.kind})}>
          {row.kind} · {row.title}<span className="block mt-1 text-muted">{date(row.at)}</span>
        </a>)}
      {!runs.length && !recent?.videos.length && !recent?.downloads.length && !recent?.organizing.length && <p className="text-sm text-muted">暂无近期活动</p>}
    </div>
  </Card>;
}

export function ActivityFeed({initial}:{initial:string|null}) {
  const {call,seconds,overview} = useConsole();
  const types = ["全部","同步入库","整理归档","播放","云下载"];
  const [filter,setFilter] = useState(initial && types.includes(initial) ? initial : "全部");
  const [search,setSearch] = useState("");
  const term = search.trim().toLowerCase();
  const [selected,select] = useState<Entry>();
  const [file,open] = useState<FileTarget>();
  const tasks = usePollingQuery<Task[]>(call,"/api/v1/sync-tasks",seconds);
  const recent = usePollingQuery<Recent>(call,"/api/v1/overview/recent",seconds);
  const playback = filter === "全部" || filter === "播放";
  const logs = usePollingQuery<LogPage>(call,playback ? "/api/v1/logs?category=playback&limit=30" : null,seconds);
  const rows = entries(overview?.recent_runs ?? [],tasks.data ?? [],recent.data,logs.data)
    .filter(row => filter === "全部" || filter === row.kind)
    .filter(row => [row.title,row.details,row.path].some(value=>value?.toLowerCase().includes(term)));
  const failed = tasks.error || recent.error || (playback && logs.error);
  return <Card title="近期活动" description="按各类最近记录的时间排序。下载显示上次查询时的状态。">
    <FilterBar>
      <SegmentedControl label="活动类型" items={types.map(t=>[t,t])} value={filter} onChange={setFilter} />
      <div className="max-w-full"><Input type="search" aria-label="搜索近期活动" placeholder="搜索近期活动" value={search} onChange={e=>setSearch(e.target.value)} /></div>
    </FilterBar>
    {failed && <p role="alert" className="text-sm text-warn">部分记录读取失败，请刷新重试。</p>}
    <div className="mt-3 divide-y divide-line">
      {rows.map((row,i) => <button type="button" key={i} onClick={()=>select(row)}
        className="flex w-full cursor-pointer flex-wrap items-center gap-2 rounded-lg p-3 text-left text-sm hover:bg-subtle">
        <span className="text-xs text-accent">{row.kind}</span>
        <span className="min-w-32 flex-1 wrap-anywhere">{row.title}</span>
        <span className="text-xs text-muted">{date(row.at)}</span>
      </button>)}
      {!rows.length && !failed && (!recent.data || (playback && !logs.data) ? <Skeleton label="正在读取活动…" embedded /> : <p className="py-6 text-sm text-muted">暂无相关活动</p>)}
    </div>
    {selected && <Drawer title="活动详情" onClose={()=>select(undefined)}>
      <div className="space-y-4 text-sm wrap-anywhere">
        <p className="text-muted">{selected.kind} · {date(selected.at)}</p>
        <p className="font-medium">{selected.title}</p>
        <p>{selected.details}</p>
        {selected.path && <PathChip path={selected.path} />}
        {selected.file && <button className="block cursor-pointer text-accent" onClick={()=>open(selected.file)}>查看文件进度</button>}
        <a href={selected.link}>查看相关记录</a>
      </div>
    </Drawer>}
    {file && <FileDrawer target={file} tasks={tasks.data} onClose={()=>open(undefined)} />}
  </Card>;
}
