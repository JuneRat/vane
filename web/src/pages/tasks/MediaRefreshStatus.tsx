import { useEffect, useState } from "react";
import { base, date, type Call, type MediaRefreshPage } from "../../api";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { href } from "../../lib/router";
import { Badge } from "../../components/ui/Badge";
import { Button, ButtonLink } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { DataList } from "../../components/ui/DataList";

import { refreshStates, blockers } from "../../lib/mediaRefresh";

export function MediaRefreshStatus({ taskId, call, seconds, revision = 0 }: { taskId: string; call: Call; seconds: number; revision?: number }) {
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const after = cursors[cursors.length - 1];
  const endpoint = `${base}/sync-tasks/${taskId}/media-refresh${after ? `?after=${encodeURIComponent(after)}` : ""}`;
  const { idlePaused } = useConsole();
  const query = usePollingQuery<MediaRefreshPage>(call, endpoint, page =>
    cursors.length > 1 ? 0 : seconds || (idlePaused && page?.items.some(item => item.state === "sending") ? 10 : 0),
  );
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
                  {item.blocked_by.includes("task_disabled") && <ButtonLink size="sm" variant="ghost" href={href(`tasks/${taskId}/settings`)}>前往同步目录设置</ButtonLink>}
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
