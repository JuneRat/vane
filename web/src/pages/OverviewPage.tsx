import { RecoveryAdmission } from "../components/domain/RecoveryAdmission";
import { Badge } from "../components/ui/Badge";
import { ButtonLink } from "../components/ui/Button";
import {
  ArrowUpRight,
  Inbox,
  Plus,
} from "lucide-react";
import { useConsole, usePageAction } from "../lib/console";
import { alerts } from "../lib/labels";
import { href } from "../lib/router";
import { Runs } from "../components/domain/RunDetailPanel";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { Card } from "../components/ui/Card";
import type { Account, Task, Server as MediaServer } from "../api";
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
    return <p className="py-6 text-xs text-muted">正在加载首页…</p>;

  const hasTasks = overview.counts.tasks_total !== "0";
  const held = overview.recovery?.held;
  const attention = [
    ["accounts_reauth_required", "账号需重新授权", "storage/sources"],
    ["events_needs_review", "事件待核对", "tasks"],
    ["pending_deletes", "删除待审批", "activity/approvals"],
    ["conflict_files", "文件冲突", "activity/files"],
  ].filter(([key]) => Number(overview.counts[key]) > 0);

  const running = overview.counts.active_runs;
  const activeTasks = tasks.data?.filter(t => t.summary?.active_run) ?? [];
  const singleRun = activeTasks.length === 1 ? activeTasks[0].summary?.active_run : null;
  return (
    <div className="space-y-5">
      {overview.recovery?.held && <RecoveryAdmission key={overview.recovery.epoch} />}
      {!held && <InitializationChecklist
        accounts={accounts.data}
        servers={servers.data}
        settings={settings.data}
        tasks={tasks.data}
        error={settings.error || accounts.error || servers.error || tasks.error}
      />}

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
            <ButtonLink variant="ghost" size="sm" href={href("tasks")}>查看任务</ButtonLink>
            <ButtonLink variant="secondary" size="sm" href={href("storage/organizer")}><Inbox size={14} />整理收件箱</ButtonLink>
            <ButtonLink variant="primary" size="sm" href={href("tasks/new")}><Plus size={14} />新建任务</ButtonLink>
          </div>
        </div>
      )}

      <div className="space-y-5">
        {(overview.alerts.length > 0 || attention.length > 0) && <Card
          title="需要处理"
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
                        ? href("storage/sources/" + a.entity_id, { tab: "auth" })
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
            <div className="divide-y divide-line">
              {attention.map(([key, label, path]) => (
                <a key={key} href={href(path)} className="flex items-center justify-between gap-3 px-5 py-3 text-sm hover:bg-subtle">
                  {label}<Badge tone="warn">{overview.counts[key]}</Badge>
                </a>
              ))}
            </div>
          )}
        </Card>}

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
    </div>
  );
}
