import { useEffect, useState } from "react";
import { base, date, type Call, type MediaRefreshBlocker, type MediaRefreshPage, type MediaRefreshState } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { href } from "../../lib/router";
import { Badge, type Tone } from "../../components/ui/Badge";
import { Button, ButtonLink } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { DataList } from "../../components/ui/DataList";

export const refreshStates: Record<MediaRefreshState, { label: string; tone: Tone; help: string }> = {
  idle: { label: "暂无记录", tone: "neutral", help: "尚无刷新记录，下一次入库完成后会自动交接。" },
  pending: { label: "等待刷新", tone: "info", help: "正在等待合并入库更新或可用执行名额。" },
  sending: { label: "等待发送结果", tone: "info", help: "已登记发送，正在执行或等待结果；请稍后刷新状态。" },
  accepted: { label: "已受理", tone: "good", help: "媒体服务器已接受刷新请求，请在媒体库核对内容是否出现。" },
  retry: { label: "等待重试", tone: "warn", help: "媒体服务暂时不可用，系统会按退避期限继续尝试；其他实例独立处理。" },
  rejected: { label: "刷新被拒绝", tone: "danger", help: "请检查媒体服务器凭据、连接和媒体库绑定。此批次已停止，后续入库会生成新的刷新。" },
  unknown: { label: "结果未知", tone: "warn", help: "发送结果未能确认，请到 Emby/Jellyfin 核对内容；此批次不会自动重发。" },
};
const blockers: Record<MediaRefreshBlocker, string> = {
  recovery_held: "恢复保护尚未解除，自动刷新暂停。",
  task_retired: "任务已退役，保留刷新记录并停止后续执行。",
  task_disabled: "任务已停用，启用后才能继续自动刷新。",
  server_disabled: "媒体实例已停用，启用后才能继续刷新。",
  invalid_configuration: "保存的媒体配置或库绑定无法验证，请检查配置。",
};

export function MediaRefreshStatus({ taskId, call, seconds, revision = 0 }: { taskId: string; call: Call; seconds: number; revision?: number }) {
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const after = cursors[cursors.length - 1];
  const endpoint = `${base}/sync-tasks/${taskId}/media-refresh${after ? `?after=${encodeURIComponent(after)}` : ""}`;
  const query = usePollingQuery<MediaRefreshPage>(call, endpoint, cursors.length === 1 ? seconds : 0);
  const { reload } = query;
  useEffect(() => {
    if (revision) void reload();
  }, [revision, reload]);
  return (
    <Card
      title="入库后的媒体刷新"
      description="逐实例展示刷新交接。“已受理”表示请求被接受，内容是否发现完成需在媒体库核对。"
      actions={<Button size="sm" variant="secondary" disabled={query.loading} onClick={() => void query.reload()}>更新媒体刷新状态</Button>}
    >
      {query.error && <p role="alert" className="mb-3 rounded-lg border border-warn-line bg-warn-soft p-3 text-xs text-warn">媒体刷新状态读取失败{query.data ? "，显示上次数据" : ""}：{query.error}</p>}
      {!query.data ? <p className="text-xs text-muted">{query.error ? "请稍后重新读取状态。" : "正在读取媒体刷新状态…"}</p> : (
        <div className="space-y-3">
          {!query.data.items.length && <p className="text-xs text-muted">{after ? "本页没有更多绑定。" : "尚未绑定媒体服务器，请在上方配置媒体库绑定。"}</p>}
          {query.data.items.map((item) => {
            const status = refreshStates[item.state];
            return (
              <article key={item.media_server_id} aria-label={`媒体刷新 ${item.server_name}`} className="min-w-0 space-y-3 rounded-xl border border-line p-3.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="min-w-0 text-sm font-medium text-ink wrap-anywhere">{item.server_name} <span className="text-xs text-muted">{item.server_kind}</span></span>
                  <Badge tone={status.tone}>{status.label}</Badge>
                </div>
                <p className="text-xs text-secondary">{status.help}</p>
                {item.newer_pending && <p className="text-xs text-info">另有新的入库更新等待处理，当前发送结果不会消费这些更新。</p>}
                {item.blocked_by.length > 0 && <div className="space-y-1 rounded-lg border border-warn-line bg-warn-soft p-2.5 text-xs text-warn">{item.blocked_by.map((reason) => <p key={reason}>{blockers[reason]}</p>)}</div>}
                <DataList items={[
                  ["当前绑定范围", item.library_id ? `媒体库 ${item.library_id}` : item.blocked_by.includes("invalid_configuration") ? "绑定配置待检查" : "整个服务器"],
                  ...(item.waiting_since ? [["入库交接时间", date(item.waiting_since)] as [string, string]] : []),
                  ...(item.sending_at ? [["发送登记时间", date(item.sending_at)] as [string, string]] : []),
                  ...(item.next_attempt_at ? [["最早尝试时间", date(item.next_attempt_at)] as [string, string]] : []),
                  ...(item.last_result && item.last_result !== item.state ? [["最近一次结果", refreshStates[item.last_result].label] as [string, string]] : []),
                ]} />
                {item.next_attempt_at && <p className="text-[11px] text-muted">达到期限后仍需等待可用执行名额；重启后保留此期限。</p>}
                <div className="flex flex-wrap gap-2">
                  <ButtonLink size="sm" variant="ghost" href={href(`media/servers/${item.media_server_id}`)}>查看媒体服务器</ButtonLink>
                  {item.blocked_by.includes("task_disabled") && <ButtonLink size="sm" variant="ghost" href={href(`tasks/${taskId}/settings`)}>前往任务设置</ButtonLink>}
                  {item.blocked_by.includes("recovery_held") && <ButtonLink size="sm" variant="ghost" href={href("overview")}>查看恢复保护</ButtonLink>}
                  {(item.state === "accepted" || item.state === "unknown") && <ButtonLink size="sm" variant="ghost" href={href("media/diagnostics", { task_id: taskId })}>查看播放诊断</ButtonLink>}
                </div>
              </article>
            );
          })}
          <div className="flex flex-wrap items-center gap-2">
            {cursors.length > 1 && <><Button size="sm" variant="ghost" disabled={query.loading} onClick={() => setCursors([null])}>返回刷新第一页</Button><Button size="sm" variant="ghost" disabled={query.loading} onClick={() => setCursors((old) => old.slice(0, -1))}>上一页刷新记录</Button><span className="text-xs text-muted">翻页期间暂停自动刷新</span></>}
            {query.data.next && <Button size="sm" variant="ghost" disabled={query.loading} onClick={() => setCursors((old) => [...old, query.data!.next])}>下一页刷新记录</Button>}
          </div>
        </div>
      )}
    </Card>
  );
}
