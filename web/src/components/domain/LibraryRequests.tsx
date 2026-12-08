import { useEffect, useState } from "react";
import type { Call, LibraryRequest, Run } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { navigate, useRoute } from "../../lib/router";
import { Card } from "../ui/Card";
import { Badge } from "../ui/Badge";
import { Button } from "../ui/Button";
import { Drawer } from "../ui/Drawer";
import { DataList } from "../ui/DataList";
import { RunDetail } from "./RunDetailPanel";

const states = {
  waiting: "等待执行", running: "正在执行", needs_review: "需要核对",
  succeeded: "已完成", failed: "执行失败", cancelled: "已取消",
};
const sources = { manual: "手动", webhook: "Webhook", organizer: "整理交接", scheduled: "目录轮转", cron: "增量定时", event: "事件目录核对", event_batch: "事件批次" };
const issues: Record<string, string> = {
  capacity: "后台执行名额已满，空闲后继续",
  busy: "任务被其他工作占用，释放后继续",
  disabled: "任务已停用，启用后继续",
  cloud_unavailable: "网盘暂不可用，稍后自动重试",
  rate_limited: "账号处于冷却期，冷却后继续",
  binding_changed: "任务配置或策略已变化，请核对后重新提交",
  authorization_revoked: "调用授权已撤销",
  target_changed: "原目录身份或位置已变化，请核对后重新提交",
  stopping: "服务正在停止，重启后继续",
  incomplete: "扫描存在截断、冲突或文件处理失败，请查看运行详情",
  execution_failed: "运行失败，请查看运行详情",
  organizer_blocked: "整理尚未完成，等待解除占用",
  archive_facts_changed: "归档内容与交接证据不同，需要核对",
  archive_root_changed: "归档目录身份或位置已变化，需要核对",
};
const terminal = (request: LibraryRequest) => ["succeeded", "failed", "cancelled"].includes(request.state);
const label = (request: LibraryRequest) => request.cancel_requested && !terminal(request) ? "正在取消" : states[request.state];
const tone = (request: LibraryRequest) => request.state === "succeeded" ? "good" : request.state === "failed" ? "danger" : request.state === "needs_review" ? "warn" : "info";
const ignoreUpdate = () => {};

export function LibraryRequests({ taskId, call, seconds, revision }: { taskId: string; call: Call; seconds: number; revision?: number }) {
  const route = useRoute();
  const selected = route.query.get("request_id");
  const [cursor, setCursor] = useState<string | null>(null);
  const endpoint = `/api/v1/sync-tasks/${taskId}/library-requests`;
  const query = usePollingQuery<{ items: LibraryRequest[]; next_cursor: string | null }>(call, `${endpoint}?newest_first=true${cursor ? `&after=${cursor}` : ""}`, cursor ? 0 : seconds);
  const { reload } = query;
  useEffect(() => { if (revision) void reload(); }, [revision, reload]);
  return <>
    <Card title="入库请求" description="受理后保留原目录和请求编号。等待与重启恢复会继续同一条请求。">
      {query.error && <p role="alert" className="text-xs text-danger">{query.error}</p>}
      {!query.data && !query.error && <p className="text-xs text-muted">正在读取请求…</p>}
      {query.data?.items.length === 0 && <p className="text-xs text-muted">暂无入库请求</p>}
      <ul className="divide-y divide-line">
        {query.data?.items.map(request => <li key={request.request_id} className="flex flex-wrap items-center justify-between gap-3 py-3">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2"><span className="min-w-0 wrap-anywhere text-sm">{sources[request.source]} · {(request.source === "cron" || request.manual?.mode === "INCREMENTAL") ? "增量扫描" : request.scope === "selection" ? `${request.events?.members.length ?? 0} 条定点提示` : request.scope === "directory" ? "单层核对" : "递归扫描"} · {request.path || "/"}</span><Badge tone={tone(request)}>{label(request)}</Badge></div>
            <p className="font-mono text-[11px] text-muted">{request.request_id}</p>
            {request.issue && <p className="text-xs text-muted">{issues[request.issue] || request.issue}</p>}
          </div>
          <Button variant="secondary" size="sm" onClick={() => navigate(`tasks/${taskId}/sync`, { request_id: request.request_id })}>查看请求</Button>
        </li>)}
      </ul>
      <div className="mt-3 flex gap-2"><Button variant="ghost" size="sm" onClick={() => { setCursor(null); void reload(); }}>最新请求</Button><Button variant="ghost" size="sm" disabled={!query.data?.next_cursor} onClick={() => setCursor(query.data?.next_cursor ?? null)}>更早请求</Button></div>
    </Card>
    {selected && <Drawer title="入库请求详情" onClose={() => navigate(`tasks/${taskId}/sync`)}>
      <RequestDetail key={selected} endpoint={`${endpoint}/${selected}`} call={call} seconds={seconds ? 2 : 0} onChanged={reload} />
    </Drawer>}
  </>;
}

function RequestDetail({ endpoint, call, seconds, onChanged }: { endpoint: string; call: Call; seconds: number; onChanged: () => Promise<unknown> }) {
  const query = usePollingQuery<{ request: LibraryRequest; run: Run | null }>(call, endpoint, seconds);
  const { act, busy } = useAsyncAction(async () => { await query.reload(); await onChanged(); });
  const request = query.data?.request;
  return <div className="space-y-5" aria-label="入库请求详情">
    {query.error && <p role="alert" className="text-xs text-danger">{query.error}</p>}
    {!request && !query.error && <p className="text-xs text-muted">正在读取请求…</p>}
    {request && <>
      <div className="flex items-center justify-between gap-2"><Badge tone={tone(request)}>{label(request)}</Badge>
        {!terminal(request) && <Button variant="danger" disabled={busy || request.cancel_requested} onClick={() => void act(() => call(endpoint + "/cancel", "POST"), "取消请求已受理")}>取消请求</Button>}
      </div>
      <DataList items={[["请求编号", request.request_id], ["目录", request.path || "/"], ["目录 ID", request.directory_id], ["来源", sources[request.source]], ["处理策略", request.actions === "upsert" ? "新增、更新与安全物化" : "完整观察后核对"], ["停用时运行一次", request.manual?.force ? "是" : "否"]]} />
      {request.events && <Card title="事件目标"><ul className="space-y-2 text-xs">{request.events.members.map(member => <li key={member.job_id} className="wrap-anywhere">文件 ID {member.file_id} → 目录 ID {member.directory_id} · {member.recursive ? "子树" : "单层"}{member.requires_review ? " · 位置不确定，需核对" : ""}</li>)}</ul></Card>}
      {request.issue && <p role="status" className="text-sm text-warn">{issues[request.issue] || request.issue}</p>}
      {request.state === "needs_review" && <p className="text-xs text-muted">不会自动更换目标或重试。核对原因后取消本请求，再提交新请求。</p>}
      {query.data?.run ? <RunDetail run={query.data.run} pollSeconds={0} onUpdate={ignoreUpdate} /> : <p className="text-xs text-muted">{terminal(request) ? "本请求未启动扫描。" : "尚未分配运行，等待期间可以取消请求。"}</p>}
    </>}
  </div>;
}
