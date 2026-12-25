import { useEffect, useState } from "react";
import type { Call, LibraryRequest, Run, Task } from "../../api";
import { retryLibraryRequest } from "../../api/libraryRetry";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { href, navigate, useRoute } from "../../lib/router";
import { Card } from "../ui/Card";
import { Badge } from "../ui/Badge";
import { Button, ButtonLink } from "../ui/Button";
import { Drawer } from "../ui/Drawer";
import { DataList } from "../ui/DataList";
import { RunDetail } from "./RunDetailPanel";

const states = {
  waiting: "等待执行", running: "正在执行", needs_review: "需要核对",
  succeeded: "已完成", failed: "执行失败", cancelled: "已取消",
};
const sources = { manual: "手动", webhook: "Webhook", organizer: "整理交接", scheduled: "目录核对", cron: "增量定时", event: "事件目录核对", event_batch: "事件批次" };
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

type Props = { task: Task; call: Call; seconds: number; revision?: number };
export function LibraryRequests(props: Props) {
  return <RequestList key={props.task.id} {...props} />;
}
function RequestList({ task, call, seconds, revision }: Props) {
  const taskId = task.id;
  const { idlePaused } = useConsole();
  const route = useRoute();
  const selected = route.query.get("request_id");
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const cursor = cursors[cursors.length - 1];
  const endpoint = `/api/v1/sync-tasks/${taskId}/library-requests`;
  const query = usePollingQuery<{ items: LibraryRequest[]; next_cursor: string | null }>(call, `${endpoint}?newest_first=true${cursor ? `&after=${cursor}` : ""}`, data =>
    cursor ? 0 : seconds || (idlePaused && data?.items.some(item => item.state === "running") ? 10 : 0));
  const { reload } = query;
  useEffect(() => { if (revision) void reload(); }, [revision, reload]);
  return <>
    <Card title="入库活动">
      {query.error && <p role="alert" className="text-xs text-danger">{query.error}</p>}
      {!query.data && !query.error && <p className="text-xs text-muted">正在读取请求…</p>}
      {query.data?.items.length === 0 && <p className="text-xs text-muted">暂无入库请求</p>}
      <ul className="divide-y divide-line">
        {query.data?.items.map(request => <li key={request.request_id} className="flex flex-wrap items-center justify-between gap-3 py-3">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2"><span className="min-w-0 wrap-anywhere text-sm">{request.source === "scheduled" && request.actions === "upsert" ? "输出补同步" : sources[request.source]} · {(request.source === "cron" || request.manual?.mode === "INCREMENTAL") ? "增量扫描" : request.scope === "selection" ? `${request.events?.members.length ?? 0} 条定点提示` : request.scope === "directory" ? "单层核对" : "递归扫描"} · {request.path || "/"}</span><Badge tone={tone(request)}>{label(request)}</Badge></div>
            {request.issue && <p className="text-xs text-muted">{issues[request.issue] || request.issue}</p>}
          </div>
          <Button variant="secondary" size="sm" onClick={() => navigate(`tasks/${taskId}/sync`, { request_id: request.request_id })}>查看请求</Button>
        </li>)}
      </ul>
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <Button variant="ghost" size="sm" onClick={() => { setCursors([null]); if (!cursor) void reload(); }}>最新请求</Button>
        <Button variant="ghost" size="sm" disabled={cursors.length === 1} onClick={() => setCursors(old => old.slice(0, -1))}>上一页请求</Button>
        <Button variant="ghost" size="sm" disabled={!query.data?.next_cursor} onClick={() => { if (query.data?.next_cursor) setCursors(old => [...old, query.data!.next_cursor]); }}>更早请求</Button>
        <span className="text-xs text-muted">第 {cursors.length} 页</span>
      </div>
    </Card>
    {selected && <Drawer title="入库请求详情" onClose={() => navigate(`tasks/${taskId}/sync`)}>
      <RequestDetail task={task} key={selected} endpoint={`${endpoint}/${selected}`} call={call} seconds={seconds ? 2 : 0} onChanged={reload} />
    </Drawer>}
  </>;
}

function RequestDetail({ task, endpoint, call, seconds, onChanged }: { task: Task; endpoint: string; call: Call; seconds: number; onChanged: () => Promise<unknown> }) {
  const { idlePaused } = useConsole();
  const query = usePollingQuery<{ request: LibraryRequest; run: Run | null; retry_of?: string | null; organizer_execution_id?: string | null }>(
    call, endpoint, data => seconds || (idlePaused && (data?.request.state === "running" || data?.request.state === "waiting") ? 2 : 0),
    undefined, value => terminal(value.request),
  );
  const { act, busy } = useAsyncAction(async () => { await query.reload(); await onChanged(); });
  const request = query.data?.request;
  const blocked = busy || !!query.error || query.loading;
  return <div className="space-y-5" aria-label="入库请求详情">
    {query.error && <p role="alert" className="text-xs text-danger">{query.error}</p>}
    {!request && !query.error && <p className="text-xs text-muted">正在读取请求…</p>}
    {request && <>
      <div className="flex items-center justify-between gap-2"><Badge tone={tone(request)}>{label(request)}</Badge>
        {!terminal(request) && <Button variant="danger" disabled={blocked || request.cancel_requested} onClick={() => void act(() => call(endpoint + "/cancel", "POST"), "取消请求已受理")}>取消请求</Button>}
      </div>
      <DataList items={[["目录", request.path || "/"], ["来源", request.source === "scheduled" && request.actions === "upsert" ? "输出补同步" : sources[request.source]], ["处理策略", request.actions === "upsert" ? "新增和更新" : "完整扫描后核对"]]} />
      {request.manual?.force && <p className="text-xs text-muted">允许任务停用时运行一次</p>}
      <details key={request.request_id} className="space-y-2">
        <summary className="cursor-pointer text-sm text-muted">技术详情</summary>
        <DataList items={[["请求编号", request.request_id], ["目录 ID", request.directory_id]]} />
      </details>
      {query.data?.retry_of && <p className="text-xs text-muted">重试来源：<a className="text-brand underline wrap-anywhere" href={`#/tasks/${request.task_id}/sync?request_id=${query.data.retry_of}`}>{query.data.retry_of}</a></p>}
      {(!terminal(request) || request.state === "cancelled") && <p className="text-xs text-muted">
        取消仅停止后续工作，已写入的文件和已完成的网盘操作保留。
        {request.source === "organizer" && "取消入库请求不会解除整理的持久占用。"}
      </p>}
      {request.events && <Card title="事件目标"><ul className="space-y-2 text-xs">{request.events.members.map(member => <li key={member.job_id} className="wrap-anywhere">文件 ID {member.file_id} → 目录 ID {member.directory_id} · {member.recursive ? "子树" : "单层"}{member.requires_review ? " · 位置不确定，需核对" : ""}</li>)}</ul></Card>}
      {request.issue && <p role="status" className="text-sm text-warn">{issues[request.issue] || request.issue}</p>}
      <NextStep request={request} organizerExecution={query.data?.organizer_execution_id} />
      {request.retry_supported && ["failed", "cancelled"].includes(request.state) && <div className="space-y-2">
        <p className="text-xs text-muted">按原目录和处理策略重试。目录或配置已变更时会停止。未收到结果时，再次点击可查询同一次重试。</p>
        <Button disabled={blocked} onClick={() => void act(async () => {
          const next = await retryLibraryRequest(call, request.task_id, request.request_id);
          navigate(`tasks/${request.task_id}/sync`, { request_id: next.request_id });
        }, "原目标重试已受理")}>按原目标重试</Button>
      </div>}
      {request.state === "succeeded" && request.task_id === task.id && <OutputLinks task={task} />}
      {query.data?.run ? <RunDetail run={query.data.run} pollSeconds={0} onUpdate={ignoreUpdate} /> : <p className="text-xs text-muted">{terminal(request) ? "本请求未启动扫描。" : "尚未分配运行，等待期间可以取消请求。"}</p>}
    </>}
  </div>;
}

function OutputLinks({ task }: { task: Task }) {
  const servers = task.summary?.bound_servers;
  return <div className="space-y-2 rounded-lg border border-line p-3">
    <p className="text-sm wrap-anywhere">本输出 · {task.local_root} · {!servers ? "请核对媒体服务器绑定" :
      !servers.length ? "仅生成 STRM，无需配置媒体服务器" : "请按实例核对收录，再用客户端试播"}</p>
    <div className="flex flex-wrap gap-2">
      <ButtonLink size="sm" href={href("activity/files", { task_id:task.id })}>查看本输出的媒体文件</ButtonLink>
      <ButtonLink size="sm" variant="secondary" href={href(`tasks/${task.id}/media`)}>查看绑定与刷新</ButtonLink>
      {servers?.map(s => s.enabled
        ? <ButtonLink key={s.id} size="sm" variant="secondary" href={href("settings/diagnostics", { task_id:task.id, media_server_id:s.id })}>{s.name} · 播放自检</ButtonLink>
        : <span className="text-xs text-warn" key={s.id}>{s.name} 已停用</span>)}
    </div>
    {!!servers?.length && <p className="text-xs text-muted">自检默认使用该输出的样本。核对指定影片时，从媒体文件详情选择「自检这部影片」。</p>}
  </div>;
}

function NextStep({ request, organizerExecution }: { request: LibraryRequest; organizerExecution?: string | null }) {
  const task = request.task_id;
  return <div className="space-y-2 text-xs text-muted">
    {request.cancel_requested && !terminal(request) && <p>等待执行器释放后结算，结算前不能创建重试。</p>}
    {request.state === "needs_review" && <p>不会自动更换目标或重试。先查看运行和目标事实，取消本请求并等待结算，再选择允许的后续操作。</p>}
    {request.state !== "succeeded" && request.source === "event_batch" && <p>事件批次保留原成员代次。取消结算后到<a className="text-brand underline" href={`#/tasks/${task}/sync`}>事件队列</a>核对具体提示并显式重试。</p>}
    {request.source === "organizer" && <p>{request.state === "succeeded" ? "查看" : "整理交接不能克隆为普通重试。到"}<a className="text-brand underline" href={`#/storage/organizer${organizerExecution ? `?execution_id=${organizerExecution}` : ""}`}>整理归档</a>{request.state !== "succeeded" && "核对归档和占用。交接失败不回滚已完成的整理。"}</p>}
    {["rate_limited", "cloud_unavailable"].includes(request.issue || "") &&
      <p>先在<a href="#/storage/sources">网盘账号</a>核对授权和冷却状态。等待中的请求会自动重试。</p>}
    {request.issue === "execution_failed" && <p>检查下方运行错误和失败目录，确认原目标仍有效后再决定是否重试。</p>}
    {request.issue === "incomplete" && <p>查看下方运行中的冲突、失败或截断；先处理阻止物化的具体原因。</p>}
    {["binding_changed", "target_changed", "archive_root_changed"].includes(request.issue || "") && <p>核对原目录 ID、当前位置及<a className="text-brand underline" href={`#/tasks/${task}/settings`}>任务配置</a>。改变目标需重新选择目录提交，不能通过原目标重试自动改指。</p>}
    {request.issue === "disabled" && <a className="text-brand underline" href={`#/tasks/${task}/settings`}>查看任务启用状态</a>}
    {request.issue === "organizer_blocked" && <a className="text-brand underline" href="#/storage/organizer">查看整理占用与显式处置</a>}
  </div>;
}
