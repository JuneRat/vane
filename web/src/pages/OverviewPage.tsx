import { ActivitySummary } from "./ActivityFeed";
import { SegmentedControl } from "../components/ui/Tabs";
import { Skeleton } from "../components/ui/Feedback";
import { initialScanLabel } from "../lib/initialScan";
import { useState } from "react";
import { FileDrawer, type FileTarget } from "../components/domain/FileDrawer";
import { supportsOfflineDownload, supportsOrganizer, supportsSync } from "../lib/drivers";
import { playbackAdvice, reasons, stages } from "../lib/playbackAdvice";
import { RecoveryAdmission } from "../components/domain/RecoveryAdmission";
import { Badge } from "../components/ui/Badge";
import { Button, ButtonLink } from "../components/ui/Button";
import {
  ArrowUpRight,
  FileVideo,
  CloudDownload,
  FolderOpen,
} from "lucide-react";
import { useConsole, usePageAction } from "../lib/console";
import { alerts, downloadStatuses } from "../lib/labels";
import { href, parseRoute } from "../lib/router";
import { Runs } from "../components/domain/RunDetailPanel";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { Card } from "../components/ui/Card";
import { date, type PlaybackFailurePage } from "../api";
import type { Account, Overview, Task } from "../api";
import { Progress } from "../components/ui/Progress";
import { executionStatuses, type OrganizerExecution } from "./storage/organizer";
import { downloading } from "./accounts/useDownloadFeed";
import type { OfflineTask } from "../api";
import { EmptyState } from "../components/ui/EmptyState";

const attentionKinds = [
  ["organizer_needs_review", "organizer_needs_review", "查看核验记录"],
  ["reauth_required", "accounts_reauth_required", "重新授权"],
  ["conflict_files", "conflict_files", "查看冲突"],
  ["events_coverage_gap", "events_coverage_gap", "检查事件"],
  ["events_needs_review", "events_needs_review", "核对事件"],
  ["pending_deletes", "pending_deletes", "查看审批"],
  ["token_expiring", "accounts_expiring_soon", "查看授权"],
] as const;

function attentionLink(kind: string, id: string, account: boolean) {
  switch (kind) {
    case "organizer_needs_review":
      return href("storage/organizer", { execution_id: id });
    case "pending_deletes":
      return href("activity/approvals", { task_id: id });
    case "conflict_files":
      return href(id ? `tasks/${id}/files` : "activity/files", { status: "CONFLICT_CREATE,CONFLICT_MOVE" });
    case "events_needs_review":
      return href(id ? `tasks/${id}/sync` : "tasks");
    default:
      if (id && !account) return href(`tasks/${id}/sync`);
      return id ? href(`storage/sources/${id}`, { tab: "auth" }) : href("storage/sources");
  }
}

function attentionRows(overview: Overview, tasks: Task[]) {
  const reauth = new Set(overview.alerts.filter(a => a.kind === "reauth_required").map(a => a.entity_id));
  type Row = { kind: string; action: string; id: string; name: string; count: string; account: boolean };
  const rows = attentionKinds.flatMap<Row>(([kind, key, action]) => {
    const entries = overview.alerts.filter(alert => alert.kind === kind);
    if (entries.length) return entries.filter(entry => kind !== "token_expiring" || !reauth.has(entry.entity_id)).map(entry => ({
      kind, action, account: entry.entity_type === "account", id: entry.entity_id, name: entry.entity_name, count: entry.count,
    }));
    // Expiring accounts can already be represented by a reauthorization alert.
    const count = overview.counts[key];
    if (kind === "token_expiring" && Number(count) <= Number(overview.counts.accounts_reauth_required || 0)) return [];
    return Number(count) > 0 ? [{ kind, action, account: false, id: "", name: "", count }] : [];
  });
  for (const alert of overview.alerts) {
    if (attentionKinds.some(([kind]) => kind === alert.kind)) continue;
    rows.push({ kind: alert.kind, action: "查看详情", account: alert.entity_type === "account", id: alert.entity_id, name: alert.entity_name, count: alert.count });
  }
  for (const row of rows) {
    if (!row.account) continue;
    const affected = tasks.filter(t => t.account_id === row.id && t.enabled && !t.source_task_id);
    if (affected.length) row.name += " · " + affected.slice(0, 3).map(t => t.name).join("、") +
      (affected.length > 3 ? ` 等 ${affected.length} 个目录` : "");
  }
  return rows;
}

function Attention({ rows }: {rows:ReturnType<typeof attentionRows>}) {
  if (!rows.length) return null;
  const render = ({ kind, action, id, name, count, account }: (typeof rows)[number]) => (
    <a key={`${kind}-${id}`} href={attentionLink(kind, id, account)}
      className="group flex items-center gap-3 px-4 py-3 text-ink hover:bg-subtle hover:no-underline md:px-5">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2 text-sm font-medium">
          {alerts[kind] || kind}
          {(!account || count !== "1") &&
            <Badge tone={kind === "conflict_files" || kind === "reauth_required" ? "danger" : "warn"}>{count}</Badge>}
        </div>
        {name && <p className="mt-1 text-xs wrap-anywhere text-muted">{name}</p>}
      </div>
      <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-accent">
        {action}<ArrowUpRight size={14} />
      </span>
    </a>
  );
  return (
    <Card title="需要处理" flush>
      <div className="divide-y divide-line">
        {rows.slice(0, 4).map(render)}
        {rows.length > 4 && <details>
          <summary className="cursor-pointer px-5 py-3 text-sm text-accent">其余 {rows.length - 4} 项</summary>
          <div className="divide-y divide-line">{rows.slice(4).map(render)}</div>
        </details>}
      </div>
    </Card>
  );
}

type Download = Pick<OfflineTask, "name" | "status" | "percent_done" | "added_at"> & {
  account_id: string; observed_at: string;
};
type Organizing = Pick<OrganizerExecution, "status"> & { id: string; rule: string; updated_at: string };
export type Recent = {
  videos: { id: string; task_id: string; library: string; path: string; created_at: string }[];
  downloads: Download[];
  organizing: Organizing[];
};

function Shortcuts({ accounts }: { accounts: Account[] }) {
  const { openDownload } = useConsole();
  const active = accounts.filter(a => a.status === "ACTIVE" && (supportsOrganizer(a) || supportsOfflineDownload(a) || supportsSync(a)));
  if (!accounts.length) return <Card><EmptyState icon={CloudDownload} title="连接你的网盘"
    description="连接后即可浏览文件、添加下载或同步影片。"
    action={<ButtonLink variant="primary" href={href("storage/sources", {add:"overview"})}>添加网盘账号</ButtonLink>} /></Card>;
  if (!active.length) return <ButtonLink href={href("storage/sources")}>管理网盘账号</ButtonLink>;
  const requested = parseRoute().query.get("account_id");
  const params = (supports: (account: Account) => boolean) => ({
    account_id: active.find(a => a.id === requested && supports(a))?.id || "",
  });
  return <Card title="常用操作">
    <div className="flex flex-wrap gap-2">
      {active.some(supportsSync) && <ButtonLink variant="primary" href={href("tasks/new",params(supportsSync))}>新建同步目录</ButtonLink>}
      {active.some(supportsOrganizer) && <ButtonLink href={href("storage/files",params(supportsOrganizer))}><FolderOpen size={15}/>浏览网盘</ButtonLink>}
      {active.some(supportsOfflineDownload) && <Button variant="secondary" onClick={() => openDownload("")}>添加下载</Button>}
    </div>
  </Card>;
}

type Metrics = {
  videos:string;
  accounts:{id:string;name:string;active:boolean;events:boolean}[];
  redirects:string;
  transcodes:string;
};

function Indicators({overview,tasks,metrics,pending,playback}:{
  overview: Overview; tasks:Task[]; metrics?:Metrics; pending:number; playback?:PlaybackFailurePage["summary"];
}) {
  const accounts = metrics?.accounts.filter(a=>a.active);
  const uptime = Math.max(0,Math.floor(overview.health.uptime_secs / 60));
  const healthy = overview.health.status === "ok" && ["ok","up"].includes(overview.health.database);
  const style = "min-w-0 rounded-xl border border-line bg-surface p-3 text-left text-xs text-secondary shadow-panel hover:bg-subtle hover:no-underline";
  const value = "my-1 block text-base font-semibold text-ink wrap-anywhere";
  return <div className="grid grid-cols-2 gap-2 lg:grid-cols-4">
    <a className={style} href={href("tasks")}>受管影片 · STRM
      <span className={value}>{metrics?.videos ?? "—"} 部</span>{tasks.length} 个同步目录
    </a>
    <a className={style} href={href("storage/sources")}>网盘与事件
      <span className={value}>{accounts?.length ?? "—"} 个账号可用</span>
      {accounts?.filter(a=>a.events).length ?? "—"} 个已开启自动发现
    </a>
    {Number(overview.counts.servers_total) > 0 ?
      <a className={style} href={href("media/diagnostics")}>播放分流 · 近一小时缓存
        <span className={value}>直放 {playback?.redirects ?? "—"} · 转码回源 {playback?.transcodes ?? "—"}</span>
        失败 {playback?.failures ?? "—"} 次
      </a> :
      <a className={style} href={href("activity/runs")}>同步概况
        <span className={value}>{tasks.filter(t=>t.enabled).length} 个目录已启用</span>
        {overview.counts.active_runs || "0"} 个正在同步
      </a>}
    <button className={style+" cursor-pointer"} onClick={()=>pending ?
      document.getElementById("attention")?.querySelector("a")?.focus() : document.getElementById("quick-status")?.scrollIntoView()}>
      系统与待办
      <span className={"my-1 block text-base font-semibold "+(pending || !healthy ? "text-warn" : "text-good")}>
        {pending ? pending+" 组待处理" : healthy ? "运行正常" : "请检查服务"}
      </span>已运行 {Math.floor(uptime/60)} 小时 {uptime%60} 分
    </button>
  </div>;
}

function QuickStatus({metrics,tasks}:{metrics?:Metrics;tasks:Task[]}) {
  return <div id="quick-status"><Card title="网盘与同步快览" flush>
    <div className="divide-y divide-line">
      {metrics?.accounts.slice(0,4).map(a=><a key={a.id} className="flex justify-between gap-2 px-4 py-3 text-sm hover:bg-subtle" href={href("storage/sources/"+a.id)}>
        <span className="truncate">{a.name}</span><span className="shrink-0 text-xs text-secondary">{!a.active ? "检查授权" : a.events ? "自动发现已开启" : "可用"}</span>
      </a>)}
      {tasks.filter(t=>!initialScanLabel(t)).slice(0,4).map(t=><a aria-label={"同步目录 · "+t.name} key={t.id} className="flex justify-between gap-2 px-4 py-3 text-sm hover:bg-subtle" href={href("tasks/"+t.id+"/sync")}>
        <span className="truncate">{t.name}</span><span className="shrink-0 text-xs text-secondary">{!t.enabled ? "已停用" : t.summary?.active_run ? "同步中" : "已启用"}</span>
      </a>)}
    </div>
  </Card></div>;
}

export function OverviewPage() {
  const { overview, call, seconds, idlePaused } = useConsole();
  const [file, openFile] = useState<FileTarget | null>(null);
  const held = overview?.recovery?.held;
  const tasks = usePollingQuery<Task[]>(call, held ? null : "/api/v1/sync-tasks",
    list => seconds || (idlePaused && list?.some(t => t.summary?.active_run) ? 10 : 0));
  const accounts = usePollingQuery<Account[]>(call, tasks.data?.length === 0 ? "/api/v1/accounts" : null, seconds);
  const list = tasks.data ?? [];
  const hasTasks = (tasks.data?.length ?? Number(overview?.counts.tasks_total)) > 0;
  const showRecent = !held && (hasTasks || !!accounts.data?.length);
  const recent = usePollingQuery<Recent>(call, showRecent ? "/api/v1/overview/recent" : null,
    data => seconds || (idlePaused && data?.organizing.some(organizingNow) ? 10 : 0));
  const metrics = usePollingQuery<Metrics>(call, !held && hasTasks ? "/api/v1/overview/metrics" : null, seconds ? 60 : 0);
  const failures = usePollingQuery<PlaybackFailurePage>(call, !held && hasTasks && overview?.counts.servers_total !== "0" ?
    "/api/v1/playback-failures?minutes=60&limit=1" : null, seconds);
  const { act } = usePageAction(tasks.reload);
  if (!overview) return <Skeleton label="正在加载首页…" />;
  if (overview.recovery?.held) return <RecoveryAdmission mode={overview.recovery.mode} />;
  const first = list.filter(t => initialScanLabel(t) && t.enabled &&
    !overview.alerts.some(a => a.kind === "reauth_required" && a.entity_id === t.account_id));
  const rows = attentionRows(overview,list);
  const failed = overview.recent_runs.some(run => run.status === "ABORTED_ERROR");
  return <div className="space-y-4">
    {hasTasks && <Indicators overview={overview} tasks={list} metrics={metrics.data} pending={rows.length}
      playback={failures.error ? undefined : failures.data?.summary} />}
    {metrics.error && <p role="alert">概况统计暂时无法刷新。</p>}
    {!!rows.length && <div id="attention"><Attention rows={rows} /></div>}
    {tasks.error && <p role="alert">任务信息读取失败，刷新后重试。{tasks.error}</p>}
    {accounts.error && <p role="alert">无法读取网盘账号，请刷新重试。{accounts.error}</p>}
    {!hasTasks && !accounts.data && !tasks.error && !accounts.error && <Skeleton label="正在读取网盘账号…" />}
    {accounts.data && <Shortcuts accounts={accounts.data} />}
    {!!first.length && <Card title="开始首次同步" description="打开目录，核对输出位置后再确认扫描。">
      <div className="flex flex-wrap gap-2">{first.map(t =>
        <ButtonLink key={t.id} href={href(`tasks/${t.id}/sync`)}>{t.name}{t.has_records && ` · ${initialScanLabel(t)}`}<ArrowUpRight size={14}/></ButtonLink>)}</div>
    </Card>}
    <InProgress tasks={list} count={Number(overview.counts.active_runs || 0)} recent={recent.data} />
    {hasTasks && <PlaybackIssue failures={failures} onOpen={openFile} />}
    {showRecent && <div className={hasTasks ? "grid items-start gap-4 lg:grid-cols-[minmax(0,1.85fr)_minmax(0,1fr)]" : ""}>
      <RecentVideos onOpen={openFile} data={recent.data} error={recent.error} hasTasks={hasTasks} />
      {hasTasks && <div className="min-w-0 space-y-4">
        <QuickStatus metrics={metrics.data} tasks={list} />
        <ActivitySummary runs={overview.recent_runs} tasks={list} recent={recent.data} />
      </div>}
    </div>}
    {file && <FileDrawer target={file} tasks={list} onClose={() => openFile(null)} />}
    {!!overview.recent_runs.length && <div className="flex flex-wrap items-start gap-3 text-sm">
      {failed && <ButtonLink variant="secondary" size="sm" href={href("activity/runs", {status:"ABORTED_ERROR"})}>查看异常中止</ButtonLink>}
      <details className="min-w-0 flex-auto">
        <summary className="cursor-pointer py-2 text-secondary">近期同步运行</summary>
        <Card flush actions={<ButtonLink variant="ghost" size="sm" href={href("activity/runs")}>查看全部</ButtonLink>}>
          <Runs runs={overview.recent_runs} tasks={list} call={call} act={act} pollSeconds={seconds || idlePaused ? 2 : 0} />
        </Card>
      </details>
    </div>}
  </div>;
}

function PlaybackIssue({onOpen,failures}: {onOpen:(target: FileTarget) => void; failures:ReturnType<typeof usePollingQuery<PlaybackFailurePage>>}) {
  const count = failures.data?.summary.failures;
  const latest = failures.error ? undefined : failures.data?.items[0];
  if (!count && !failures.error) return null;
  return <Card flush>
    <a className="flex flex-wrap justify-between gap-2 px-5 py-3 text-xs hover:bg-subtle" href={href("media/diagnostics", {minutes:"60"})}>
      <span className="text-warn">{failures.error ? "播放失败记录读取失败" : "近 1 小时缓存中有 " + count + " 次播放请求失败"}</span>
      <span>查看播放诊断 ↗</span>
    </a>
      {latest && <div className="space-y-1 px-5 py-3 text-sm wrap-anywhere">
        <p className="font-medium">最近一次失败 · HTTP {latest.status} · {(latest.reason && Object.hasOwn(reasons, latest.reason) && reasons[latest.reason]) || stages[latest.stage]?.label || "未分类"}</p>
        <p className="text-xs text-secondary">{playbackAdvice(latest)}</p>
        <a className="text-xs" href={href("media/diagnostics", {
          minutes:"60", stage:latest.stage, status:String(latest.status), listener:latest.listener || "",
          server_id:latest.server_id || "", task_id:latest.task_id || "",
        })}>查看同类失败</a>
        {latest.media_file_id && <button type="button" className="ml-3 cursor-pointer text-xs text-accent"
          onClick={() => latest.media_file_id && onOpen({id:latest.media_file_id,taskId:latest.task_id ?? undefined})}>
          查看文件进度
        </button>}
      </div>}
  </Card>;
}

const organizingNow = (item: Organizing) => ["PENDING", "RUNNING", "PAUSED_RATE_LIMIT"].includes(item.status);

function InProgress({ tasks, count, recent }: { tasks: Task[]; count: number; recent?: Recent }) {
  const active = tasks.filter(t => t.summary?.active_run);
  const organizing = recent?.organizing.filter(organizingNow) ?? [];
  const downloads = recent?.downloads.filter(downloading) ?? [];
  const running = Math.max(count, active.length);
  if (!running && !organizing.length && !downloads.length) return null;
  const run = running === 1 ? active[0]?.summary?.active_run : null;
  return <Card title="正在进行" flush>
    <div className="divide-y divide-line">
      {running > 0 && <a className="flex flex-wrap justify-between gap-2 px-5 py-3 text-sm hover:bg-subtle"
        href={href("activity/runs", {run_id:run?.id || ""})}>
        <span className="text-ink wrap-anywhere">同步入库 · {active.slice(0, 3).map(t => t.name).join("、") || "同步目录"}
          {run?.cancel_requested ? " · 等待停止" : run?.status === "PAUSED_COOLDOWN" ? " · 等待限流恢复" : ""}
        </span>
        <span>{running} 个运行中 · 查看进度</span>
      </a>}
      {organizing.map(item => <OrganizerRow key={item.id} item={item} />)}
      {downloads.map((item,i) => <DownloadRow key={i} item={item} />)}
    </div>
  </Card>;
}

function OrganizerRow({item}: {item: Organizing}) {
  return <a className="flex flex-wrap items-center justify-between gap-2 px-5 py-3 text-sm hover:bg-subtle"
    href={href("storage/organizer",{execution_id:item.id})}>
    <span className="text-ink wrap-anywhere">整理 · {item.rule}</span>
    <span className="text-xs">{date(item.updated_at)} · {executionStatuses[item.status]}</span>
  </a>;
}

function DownloadRow({item}: {item: Download}) {
  const percent = item.status === "DOWNLOADING" ? item.percent_done : null;
  const [label,tone] = downloadStatuses[item.status] ?? downloadStatuses.UNKNOWN;
  return <a className="flex items-center gap-3 px-5 py-3 hover:bg-subtle hover:no-underline"
    href={href("storage/downloads",{account_id:item.account_id})}>
    <CloudDownload size={19} className="shrink-0 text-accent" />
    <div className="min-w-0 flex-1">
      <p className="text-sm font-medium text-ink wrap-anywhere">{item.name || "云下载任务"}</p>
      <p className="mt-1 text-xs text-muted">下载状态更新于 {date(item.observed_at)}</p>
      {percent !== null && <Progress aria-label="下载进度" max={100} value={percent} />}
    </div>
    <Badge tone={tone}>{label}{percent !== null && ` ${Math.round(percent)}%`}</Badge>
  </a>;
}

function RecentVideos({data, error, hasTasks, onOpen}: {onOpen:(target:FileTarget)=>void; data?: Recent; error?: string; hasTasks: boolean}) {
  const downloads = data?.downloads.filter(d => !downloading(d)) ?? [];
  const organizing = data?.organizing.filter(o => !organizingNow(o) && o.status !== "NEEDS_REVIEW") ?? [];
  const videos = data?.videos ?? [];
  const [tab,change] = useState("影片");
  return <div className="min-w-0 space-y-4">
    {error && <p role="alert" className="text-sm text-warn">最近记录读取失败，{data ? "保留上次快照。" : "请刷新后重试。"}</p>}
    {(hasTasks || videos.length > 0 || downloads.length > 0 || organizing.length > 0) && <Card title={"最近"+tab} flush
      actions={<SegmentedControl label="最近记录" items={[["影片","影片"],["下载","下载"],["整理","整理"]]} value={tab} onChange={change} />}>
      {tab === "整理" ? <div className="divide-y divide-line">
        {organizing.map(item => <OrganizerRow key={item.id} item={item}/>)}
        {!organizing.length && <p className="p-4 text-sm text-muted">暂无已结束的整理记录</p>}
      </div> : tab === "下载" ? <div className="divide-y divide-line">
        <p className="p-4 text-xs text-secondary">{downloads.length ? "以网盘上次返回的状态为准" : "暂无已结束的下载快照"}</p>
        {downloads.map((item,i) => <DownloadRow key={i} item={item} />)}
      </div> :
      <div className="divide-y divide-line">
        {!videos.length && !error && (data
          ? <EmptyState icon={FileVideo} title="暂无已登记的视频。"
              description="查看同步目录的扫描进度，或从网盘选择需要整理的文件。"
              action={<><ButtonLink size="sm" href={href("tasks")}>查看同步目录</ButtonLink>
                <ButtonLink size="sm" variant="secondary" href={href("storage/files")}>浏览网盘</ButtonLink></>} />
          : <Skeleton label="正在读取影片…" embedded />)}
        {videos.map(video => {
          const parts = video.path.split("/");
          const title = parts.pop()?.replace(/\.strm$/i,"") || video.path;
          return <button type="button" key={video.id} className="flex w-full cursor-pointer items-center gap-3 px-5 py-3 text-left hover:bg-subtle"
            onClick={() => onOpen({id:video.id,taskId:video.task_id})}>
            <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent"><FileVideo size={19} /></span>
            <div className="min-w-0 flex-1">
              <p className="text-sm font-medium text-ink wrap-anywhere">{title}</p>
              <p className="mt-1 text-xs text-muted wrap-anywhere">{[video.library,...parts].join(" / ")} · {date(video.created_at)}</p>
            </div>
            <Badge tone="good">已登记</Badge><ArrowUpRight size={14} className="shrink-0"/>
          </button>;
        })}
      </div>}
    </Card>}
  </div>;
}
