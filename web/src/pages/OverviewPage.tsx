import { Badge } from "../components/ui/Badge";
import {
  ArrowUpRight,
  Cloud,
  Server,
  FolderSync,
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
import type { Open115Settings } from "./SettingsPage";
import { InitializationChecklist } from "../components/domain/InitializationChecklist";
export function OverviewPage() {
  const { overview, call, seconds } = useConsole();
  const accounts = usePollingQuery<Account[]>(
      call,
      "/api/v1/accounts",
      seconds,
    ),
    tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks", seconds),
    settings = usePollingQuery<Open115Settings>(call, "/api/v1/settings/115", seconds),
    servers = usePollingQuery<MediaServer[]>(call, "/api/v1/media-servers", seconds);
  const { act } = usePageAction(accounts.reload);
  if (!overview)
    return <p className="my-2.5 wrap-anywhere text-muted">正在读取总览…</p>;
  const cards = [
    ["网盘账号", "accounts_total", "accounts", Cloud],
    ["媒体服务器", "servers_total", "servers", Server],
    ["同步任务", "tasks_total", "tasks", FolderSync],
    ["待审批删除", "pending_deletes", "approvals", ShieldCheck],
  ] as const;
  return (
    <>
      <InitializationChecklist overview={overview} settings={settings.data} tasks={tasks.data} error={settings.error} />
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4 lg:gap-4">
        {cards.map(([title, key, path, Icon]) => (
          <a
            className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent rounded-xl border border-line bg-surface p-4 text-ink shadow-panel hover:border-accent hover:no-underline lg:p-5"
            key={key}
            href={href(path)}
          >
            <div className="mb-4 flex justify-between text-accent">
              <Icon size={18} />
              <ArrowUpRight size={16} />
            </div>
            <strong className="block text-2xl leading-[1.2] font-semibold tracking-[-1px] md:text-[32px]">
              {overview.counts[key] || "0"}
            </strong>
            <span className="text-xs text-muted">{title}</span>
          </a>
        ))}
      </div>
      <Card
        title="待处理提醒"
        description="授权、同步与文件管理中需要关注的事项"
      >
        {overview.alerts.length ? (
          <div>
            {overview.alerts.map((a, i) => {
              const path =
                a.kind === "pending_deletes"
                  ? href("approvals", { task_id: a.entity_id })
                  : a.kind === "conflict_files"
                    ? href("files", {
                        task_id: a.entity_id,
                        status: "CONFLICT_CREATE,CONFLICT_MOVE",
                      })
                    : a.entity_type === "account"
                      ? href("accounts/" + a.entity_id + "/auth")
                      : href("tasks/" + a.entity_id + "/sync");
              return (
                <a
                  className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent text-accent hover:underline flex items-center gap-3 border-b border-line py-3 last:border-b-0"
                  key={i}
                  href={path}
                >
                  <div className="flex-1">
                    <strong>{a.entity_name}</strong>
                    <small className="block font-normal wrap-anywhere text-xs text-muted">
                      {alerts[a.kind] || a.kind}
                    </small>
                  </div>
                  <Badge tone="warn">{a.count}</Badge>
                  <ArrowUpRight size={16} />
                </a>
              );
            })}
          </div>
        ) : (
          <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
            当前没有待处理提醒
          </p>
        )}
      </Card>
      <PlaybackStats call={call} seconds={seconds} tasks={tasks.data} servers={servers.data} />
      <Card title="账号配额">
        {accounts.error && <p role="alert" className="text-sm text-warn">账号配额读取失败{accounts.data ? "，显示上次数据" : ""}：{accounts.error}</p>}
        {!accounts.data && !accounts.error && <p className="text-sm text-muted">正在读取账号配额…</p>}
        {accounts.data?.map((a) => (
          <QuotaMeter key={a.id} a={a} />
        ))}
        {!accounts.error && accounts.data?.length === 0 && (
          <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
            添加账号后可查看配额与冷却状态。
            <a
              className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent text-accent hover:underline"
              href="#/accounts"
            >
              添加 115 账号
            </a>
          </p>
        )}
      </Card>
      <Card title="近期运行">
        {tasks.error && <p role="alert" className="text-sm text-warn">任务信息读取失败：{tasks.error}</p>}
        <Runs
          runs={overview.recent_runs}
          tasks={tasks.data || []}
          call={call}
          act={act}
          pollSeconds={seconds ? 2 : 0}
        />
      </Card>
    </>
  );
}
