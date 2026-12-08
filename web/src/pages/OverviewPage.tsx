import { RecoveryAdmission } from "../components/domain/RecoveryAdmission";
import { Badge } from "../components/ui/Badge";
import { ButtonLink } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import {
  ArrowUpRight,
  CheckCircle2,
  Cloud,
  FolderSync,
  PlayCircle,
  ShieldCheck,
} from "lucide-react";
import { useConsole, usePageAction } from "../lib/console";
import { alerts } from "../lib/labels";
import { href } from "../lib/router";
import { Runs } from "../components/domain/RunDetailPanel";
import { QuotaMeter } from "../components/domain/QuotaMeter";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { Card } from "../components/ui/Card";
import type { Account, Task, Server as MediaServer } from "../api";
import { PlaybackStats } from "../components/domain/PlaybackStats";
import type { Open115Settings } from "../components/domain/Open115AppIdInline";
import { InitializationChecklist } from "../components/domain/InitializationChecklist";

export function OverviewPage() {
  const { overview, call, seconds } = useConsole();
  const accounts = usePollingQuery<Account[]>(
      call,
      "/api/v1/accounts",
      seconds,
    ),
    tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks", seconds),
    settings = usePollingQuery<Open115Settings>(
      call,
      "/api/v1/settings/115",
      seconds,
    ),
    servers = usePollingQuery<MediaServer[]>(
      call,
      "/api/v1/media-servers",
      seconds,
    );
  const { act } = usePageAction(accounts.reload);

  if (!overview)
    return <p className="py-6 text-xs text-muted">正在读取控制面概览…</p>;

  const pendingAttention =
    Number(overview.counts.pending_deletes || 0) +
    Number(overview.counts.conflict_files || 0) +
    Number(overview.counts.events_needs_review || 0) +
    Number(overview.counts.accounts_reauth_required || 0);

  const kpis = [
    {
      label: "同步任务",
      value: overview.counts.tasks_total || "0",
      sub:
        overview.counts.active_runs && overview.counts.active_runs !== "0"
          ? `${overview.counts.active_runs} 个运行中`
          : "空闲就绪",
      path: "tasks",
      icon: FolderSync,
      tone:
        overview.counts.active_runs && overview.counts.active_runs !== "0"
          ? ("info" as const)
          : ("neutral" as const),
    },
    {
      label: "存储源",
      value: overview.counts.accounts_total || "0",
      sub:
        overview.counts.accounts_reauth_required &&
        overview.counts.accounts_reauth_required !== "0"
          ? `${overview.counts.accounts_reauth_required} 个需重新授权`
          : "连接状态正常",
      path: "storage/sources",
      icon: Cloud,
      tone:
        overview.counts.accounts_reauth_required &&
        overview.counts.accounts_reauth_required !== "0"
          ? ("danger" as const)
          : ("good" as const),
    },
    {
      label: "媒体服务器",
      value: overview.counts.servers_total || "0",
      sub: "Emby / Jellyfin 代理",
      path: "media",
      icon: PlayCircle,
      tone: "neutral" as const,
    },
    {
      label: "待处理事项",
      value: String(pendingAttention),
      sub:
        pendingAttention > 0
          ? `待审 ${overview.counts.pending_deletes || "0"} · 冲突 ${overview.counts.conflict_files || "0"}`
          : "全部清空",
      path:
        overview.counts.pending_deletes && overview.counts.pending_deletes !== "0"
          ? "activity/approvals"
          : "activity/files",
      icon: ShieldCheck,
      tone: pendingAttention > 0 ? ("warn" as const) : ("good" as const),
    },
  ];

  return (
    <div className="space-y-5">
      {overview.recovery?.held && <RecoveryAdmission key={overview.recovery.epoch} />}
      <InitializationChecklist
        overview={overview}
        settings={settings.data}
        tasks={tasks.data}
        error={settings.error}
      />

      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4 lg:gap-4">
        {kpis.map((item) => {
          const Icon = item.icon;
          return (
            <a
              key={item.label}
              href={href(item.path)}
              className="group rounded-xl border border-line bg-surface p-4 text-ink shadow-panel transition-all hover:border-line-strong hover:no-underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            >
              <div className="flex items-center justify-between text-muted">
                <span className="inline-flex items-center gap-1.5 text-xs font-medium">
                  <Icon size={14} className="text-muted group-hover:text-accent" />
                  {item.label}
                </span>
                <ArrowUpRight
                  size={14}
                  className="opacity-40 transition-transform group-hover:translate-x-0.5 group-hover:-translate-y-0.5 group-hover:opacity-100"
                />
              </div>
              <div className="mt-2.5 flex items-baseline justify-between gap-2">
                <strong className="font-mono text-2xl font-semibold tracking-tight tabular-nums">
                  {item.value}
                </strong>
                <Badge tone={item.tone}>{item.sub}</Badge>
              </div>
            </a>
          );
        })}
      </div>

      <div className="grid grid-cols-1 gap-5 lg:grid-cols-[1.35fr_1fr]">
        <div className="min-w-0 space-y-5">
          <Card
            title="待办收件箱"
            description="聚合待审批删除、文件冲突、事件待核对与授权告警"
            flush
          >
            {overview.alerts.length ? (
              <div className="divide-y divide-line">
                {overview.alerts.map((a, i) => {
                  const path =
                    a.kind === "pending_deletes"
                      ? href("activity/approvals", { task_id: a.entity_id })
                      : a.kind === "conflict_files"
                        ? href("activity/files", {
                            task_id: a.entity_id,
                            status: "CONFLICT_CREATE,CONFLICT_MOVE",
                          })
                        : a.entity_type === "account"
                          ? href("accounts/" + a.entity_id + "/auth")
                          : href("tasks/" + a.entity_id + "/sync");
                  const tone =
                    a.kind === "reauth_required" || a.kind === "conflict_files"
                      ? "danger"
                      : "warn";
                  return (
                    <a
                      className="group flex items-center gap-3 px-4 py-3 text-ink transition-colors hover:bg-subtle/60 hover:no-underline md:px-5"
                      key={i}
                      href={path}
                    >
                      <div className="min-w-0 flex-1">
                        <div className="text-[13px] font-medium group-hover:text-accent">
                          {a.entity_name}
                        </div>
                        <div className="mt-0.5 text-xs text-muted">
                          {alerts[a.kind] || a.kind}
                        </div>
                      </div>
                      <Badge tone={tone} dot>
                        {a.count}
                      </Badge>
                      <ArrowUpRight size={14} className="shrink-0 text-muted group-hover:text-ink" />
                    </a>
                  );
                })}
              </div>
            ) : (
              <EmptyState
                icon={CheckCircle2}
                title="一切正常，没有待处理事项"
                description="授权有效、无删除待审批、无文件冲突与事件缺口。"
              />
            )}
          </Card>

          <Card
            title="近期同步运行"
            flush
            actions={
              <ButtonLink variant="ghost" size="sm" href={href("activity/runs")}>
                查看全部
                <ArrowUpRight size={13} />
              </ButtonLink>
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
          </Card>
        </div>

        <div className="min-w-0 space-y-5">
          <PlaybackStats
            call={call}
            seconds={seconds}
            tasks={tasks.data}
            servers={servers.data}
          />

          <Card
            title="存储源配额与状态"
            actions={
              <ButtonLink variant="ghost" size="sm" href={href("storage/sources")}>
                管理存储源
                <ArrowUpRight size={13} />
              </ButtonLink>
            }
          >
            {accounts.error && (
              <p role="alert" className="mb-3 text-xs text-warn">
                存储源配额读取失败{accounts.data ? "，显示上次数据" : ""}：
                {accounts.error}
              </p>
            )}
            {!accounts.data && !accounts.error && (
              <p className="text-xs text-muted">正在读取存储源配额…</p>
            )}
            {accounts.data?.map((a) => (
              <QuotaMeter key={a.id} a={a} compact />
            ))}
            {!accounts.error && accounts.data?.length === 0 && (
              <EmptyState
                icon={Cloud}
                title="尚未接入存储源"
                description="添加存储源后即可查看配额水位、冷却状态与事件监听。"
                action={
                  <ButtonLink variant="primary" size="sm" href={href("storage/sources")}>
                    添加存储源
                  </ButtonLink>
                }
              />
            )}
          </Card>
        </div>
      </div>
    </div>
  );
}
