import { supportsSync } from "../lib/drivers";
import { playbackAdvice, reasons, stages } from "../lib/playbackAdvice";
import { RecoveryAdmission } from "../components/domain/RecoveryAdmission";
import { Badge } from "../components/ui/Badge";
import { ButtonLink } from "../components/ui/Button";
import {
  ArrowUpRight,
  FolderSync,
  Server,
  ListChecks,
  FileVideo,
  CloudDownload,
  Inbox,
  Plus,
} from "lucide-react";
import { useConsole, usePageAction } from "../lib/console";
import { alerts } from "../lib/labels";
import { href, parseRoute } from "../lib/router";
import { Runs } from "../components/domain/RunDetailPanel";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { Card } from "../components/ui/Card";
import { date, type PlaybackFailurePage } from "../api";
import type { Account, Overview, Task } from "../api";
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
      return href("activity/files", { task_id: id, status: "CONFLICT_CREATE,CONFLICT_MOVE" });
    case "events_needs_review":
      return href(id ? `tasks/${id}/sync` : "tasks");
    default:
      if (id && !account) return href(`tasks/${id}/sync`);
      return id ? href(`storage/sources/${id}`, { tab: "auth" }) : href("storage/sources");
  }
}

function Snapshot({ overview, directories }: { overview: Overview; directories?: number }) {
  const { counts } = overview;
  const cards = [
    { label: "同步目录", count: directories, icon: FolderSync, path: "tasks", tone: "text-accent bg-accent-soft" },
    { label: "媒体服务器", count: counts.servers_total, icon: Server, path: "media/servers", tone: "text-good bg-good-soft" },
    { label: "同步运行中", count: counts.active_runs, icon: ListChecks, path: "activity/runs", tone: "text-accent bg-accent-soft" },
    { label: "整理待核验", count: counts.organizer_needs_review, icon: Inbox, path: "storage/organizer", tone: "text-warn bg-warn-soft" },
  ];
  return <section aria-label="入库统计" className="grid grid-cols-2 gap-3 lg:grid-cols-4">
    {cards.map(({ label, count, icon: Icon, path, tone }) => (
      <a key={label} href={href(path)} className="flex items-center gap-3 rounded-2xl border border-line bg-surface p-3 text-ink shadow-panel hover:border-accent hover:no-underline md:p-4">
        <span className={`grid size-9 shrink-0 place-items-center rounded-xl ${tone}`}><Icon size={18} /></span>
        <div className="min-w-0">
          <span className="block text-xs text-secondary">{label}</span>
          <strong className="text-xl tabular-nums wrap-anywhere">{count ?? "—"}</strong>
        </div>
      </a>
    ))}
  </section>;
}

function Attention({ overview }: { overview: Overview }) {
  type Row = { kind: string; action: string; id: string; name: string; count: string; account: boolean };
  const rows = attentionKinds.flatMap<Row>(([kind, key, action]) => {
    const entries = overview.alerts.filter(alert => alert.kind === kind);
    if (entries.length) return entries.map(entry => ({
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
  if (!rows.length) return null;
  return (
    <Card title="需要处理" flush>
      <div className="divide-y divide-line">
        {rows.map(({ kind, action, id, name, count, account }) => (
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
        ))}
      </div>
    </Card>
  );
}

export function OverviewPage() {
  const { overview, call, seconds } = useConsole();
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks", seconds);
  const accounts = usePollingQuery<Account[]>(call, tasks.data?.length === 0 ? "/api/v1/accounts" : null, seconds);
  const { act } = usePageAction(tasks.reload);
  if (!overview)
    return <p className="py-6 text-xs text-muted">正在加载首页…</p>;

  const hasTasks = (tasks.data?.length ?? Number(overview.counts.tasks_total)) > 0;
  const held = overview.recovery?.held;
  const hasAborted = overview.recent_runs.some(run => run.status === "ABORTED_ERROR");
  const running = overview.counts.active_runs;
  const activeTasks = tasks.data?.filter(t => t.summary?.active_run) ?? [];
  const singleRun = activeTasks.length === 1 ? activeTasks[0].summary?.active_run : null;
  return (
    <div className="space-y-5">
      {overview.recovery?.held && (
        <RecoveryAdmission mode={overview.recovery.mode} />
      )}
      {!held && !hasTasks && !tasks.error && (
        accounts.error ? <p role="alert">无法读取网盘账号，请刷新重试。{accounts.error}</p>
        : !accounts.data ? <p role="status">正在读取网盘账号…</p>
        : <div className="rounded-xl border border-line bg-surface">
          {!accounts.data.length ? <EmptyState icon={CloudDownload} title="连接你的网盘"
            description="连接后即可同步影片、管理网盘文件和使用云下载。"
            action={<ButtonLink variant="primary" href={href("storage/sources", {add:"overview"})}>添加网盘账号</ButtonLink>} />
          : accounts.data.some(a => a.status === "ACTIVE" && supportsSync(a)) ? <EmptyState icon={FolderSync} title="创建第一个同步目录"
            description="选择网盘目录，生成 Emby 和 Jellyfin 可读取的 STRM 文件。"
            action={<ButtonLink variant="primary" href={href("tasks/new", {account_id:parseRoute().query.get("account_id") || ""})}>新建同步目录</ButtonLink>} />
          : <EmptyState title="暂无可用的网盘账号" description="请选择支持同步的驱动，并确认账号已启用且授权有效。"
            action={<ButtonLink variant="primary" href={href("storage/sources")}>管理网盘账号</ButtonLink>} />}
        </div>
      )}

      {hasTasks && !held && (
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h2 className="text-xl font-semibold tracking-tight text-ink">入库概况</h2>
          {Number(running) > 0 && (
            <ButtonLink variant="ghost" size="sm" href={Number(running) === 1 && singleRun
              ? href("activity/runs", { run_id: singleRun.id })
              : href("activity/runs")}>
              {running} 个运行中 · 查看进度
            </ButtonLink>
          )}
          <div className="flex flex-wrap gap-2">
            <ButtonLink variant="ghost" size="sm" href={href("storage/downloads")}><CloudDownload size={14} />云下载</ButtonLink>
            <ButtonLink variant="secondary" size="sm" href={href("storage/organizer")}><Inbox size={14} />整理归档</ButtonLink>
            <ButtonLink variant="primary" size="sm" href={href("tasks/new")}><Plus size={14} />新建同步目录</ButtonLink>
          </div>
        </div>
      )}

      {!held && hasTasks && <Snapshot overview={overview} directories={tasks.data && new Set(tasks.data.map(t => t.source_task_id || t.id)).size} />}
      <div className="space-y-5">
        <div className={overview.alerts.length && hasTasks && !held ? "grid items-start gap-5 lg:grid-cols-2" : "space-y-5"}>
          <Attention overview={overview} />
          {hasTasks && !held && <RecentVideos />}
        </div>

        {(hasTasks || tasks.error || overview.recent_runs.length > 0) && <Card
          title="近期同步运行"
          flush
          actions={
            <>
              {hasAborted && (
                <ButtonLink variant="secondary" size="sm" href={href("activity/runs", { status: "ABORTED_ERROR" })}>
                  查看异常中止
                </ButtonLink>
              )}
              <ButtonLink variant="ghost" size="sm" href={href("activity/runs")}>
                查看全部
                <ArrowUpRight size={13} />
              </ButtonLink>
            </>
          }
        >
          {tasks.error && (
            <p role="alert" className="mx-4 mt-3 text-xs text-warn">
              任务信息读取失败：{tasks.error}
            </p>
          )}
          <Runs
            runs={overview.recent_runs}
            tasks={tasks.data || []}
            call={call}
            act={act}
            pollSeconds={seconds ? 2 : 0}
          />
        </Card>}
      </div>
    </div>
  );
}

type RecentVideo = { id: string; task_id: string; library: string; path: string; created_at: string };

function RecentVideos() {
  const { call, seconds } = useConsole();
  const recent = usePollingQuery<RecentVideo[]>(call, "/api/v1/media-files/recent", seconds);
  const failures = usePollingQuery<PlaybackFailurePage>(call, "/api/v1/playback-failures?minutes=60&limit=1", seconds);
  const count = failures.data?.summary.failures;
  const latest = failures.error ? undefined : failures.data?.items[0];
  return <Card title="最近入库" flush
    description="按首次登记时间显示最近 6 条视频。打开影片可检查 STRM、刷新和播放。"
    actions={<ButtonLink variant="ghost" size="sm" href={href("activity/files")}>全部托管文件</ButtonLink>}>
    <div className="divide-y divide-line">
      <a className="flex flex-wrap justify-between gap-2 px-5 py-3 text-xs hover:bg-subtle" href={href("media/diagnostics", {minutes:"60"})}>
        <span className={count ? "text-warn" : "text-muted"}>{failures.error ? "播放失败记录读取失败" : count === undefined ? "正在读取播放记录…" : count ? "近 1 小时缓存中有 " + count + " 次播放请求失败" : "近 1 小时缓存中暂无失败请求"}</span>
        <span>查看播放诊断 ↗</span>
      </a>
      {latest && <div className="space-y-1 px-5 py-3 text-sm wrap-anywhere">
        <p className="font-medium">最近一次失败 · HTTP {latest.status} · {(latest.reason && Object.hasOwn(reasons, latest.reason) && reasons[latest.reason]) || stages[latest.stage]?.label || "未分类"}</p>
        <p className="text-xs text-secondary">{playbackAdvice(latest)}</p>
        <a className="text-xs" href={href("media/diagnostics", {
          minutes:"60", stage:latest.stage, status:String(latest.status), listener:latest.listener || "",
          server_id:latest.server_id || "", task_id:latest.task_id || "",
        })}>查看同类失败</a>
      </div>}
      {recent.error ? <p role="alert" className="p-4 text-sm text-warn">最近入库读取失败，请刷新后重试。</p>
        : !recent.data?.length ? <p className="p-4 text-sm text-muted">{recent.data ? "暂无已登记的视频。" : "正在读取影片…"}</p>
        : recent.data.map(video => <a key={video.id} className="flex items-center justify-between gap-3 px-5 py-3 hover:bg-subtle hover:no-underline"
          href={href("activity/files",{task_id:video.task_id,file:video.id})}>
          <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent"><FileVideo size={19} /></span>
          <div className="min-w-0 flex-1">
            <p className="text-sm font-medium text-ink wrap-anywhere">{video.path}</p>
            <p className="mt-1 text-xs text-muted wrap-anywhere">{video.library} · {date(video.created_at)}</p>
          </div>
          <span className="shrink-0 text-xs text-accent">追踪影片 ↗</span>
        </a>)}
    </div>
  </Card>;
}
