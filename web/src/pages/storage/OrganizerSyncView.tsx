import { useState } from "react";
import { date, type Call } from "../../api";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import type { OrganizerSyncPage } from "./organizer";

const statuses: Record<OrganizerSyncPage["items"][number]["status"], string> = {
  PENDING: "等待同步", ACCEPTED: "同步已受理", SKIPPED: "已跳过同步", NO_MATCH: "没有匹配的同步任务", NEEDS_REVIEW: "同步待人工核对",
};
const issues: Record<string, string> = {
  background_capacity: "后台容量已满，等待下次派发",
  task_busy: "任务忙，等待下次派发", task_disabled: "任务停用，等待启用", rate_limited: "上游冷却或配额不足，等待重试",
  upstream_unavailable: "目录读取暂不可用，等待重试", task_binding_changed: "原任务归属已变化",
  archive_facts_changed: "归档文件事实与已完成记录不符", archive_root_changed: "原归档目录身份或路径已变化",
  sync_admission_failed: "同步准入失败", server_stopping: "服务正在退出，原请求已保留",
  offline_execution: "离线执行不触发同步", auto_sync_disabled: "完成时未启用自动同步",
  task_root_invalid: "任务根配置无效", task_root_ambiguous: "任务根无法唯一确定", task_scope_invalid: "归档目录不能作为同步任务根",
};
const runStatuses: Record<string, string> = {
  RUNNING: "同步运行中", COMPLETED: "同步已完成", PAUSED_COOLDOWN: "同步冷却暂停",
  ABORTED_ERROR: "同步已中止", CANCELLED: "同步已取消", DELETE_FROZEN: "同步完成，删除已冻结",
};

function Reminder({ page }: { page: OrganizerSyncPage }) {
  const notice = page.notification;
  if (!notice || (!notice.active && !notice.outcome)) return null;
  const result = {
    sending: "已领取，等待接收端确认",
    deferred: "投递未获确认",
    acknowledged: "接收端已确认",
  };
  return <section aria-label="整理通知" className="space-y-1 rounded-lg border border-line p-3 text-xs">
    <h4 className="font-medium">{notice.active ? "整理或入库需要核对" : "当前无需提醒"}</h4>
    {!page.notifications_enabled && <p>通知已关闭 · <a href="#/settings/notifications">配置运维通知</a></p>}
    {notice.outcome && <p>第 {notice.rounds} 轮 · {result[notice.outcome]}
      {notice.last_attempt && <> · {date(notice.last_attempt)}</>}</p>}
    {notice.active && page.notifications_enabled && <p className="text-muted">
      {notice.eligible_at ? "最早再次提醒时间 " + date(notice.eligible_at) : "等待后台发送通知"}。通知重试不会重新整理或同步。
    </p>}
  </section>;
}

export function OrganizerSyncView({ id, call, completed }: { id: string; call: Call; completed: boolean }) {
  const [after, setAfter] = useState(-1);
  const { seconds, idlePaused } = useConsole();
  const sync = usePollingQuery<OrganizerSyncPage>(
    call, `/api/v1/organizer/executions/${id}/sync?after_step=${after}&limit=50`,
    page => seconds || (idlePaused && (page?.notification?.active || page?.items.some(item =>
      item.status === "PENDING" || item.library_request?.state === "running" || item.library_request?.state === "waiting"))) ? 3 : 0, undefined,
    page => completed && !page.notification?.active && page.items.every(item =>
      item.library_request ? ["failed", "succeeded", "cancelled"].includes(item.library_request.state)
        : ["SKIPPED", "NO_MATCH"].includes(item.status)),
  );
  return <div className="space-y-2 border-t border-line pt-3" aria-label="归档后的同步状态">
    <h3 className="text-sm font-medium text-ink">归档后的同步</h3>
    <p className="text-xs text-muted">全部归档核验完成后，按完成时的任务绑定同步。同步结果与整理结果分别记录。</p>
    {sync.error && <p role="alert" className="text-xs text-danger wrap-anywhere">{sync.error}</p>}
    {!sync.data && !sync.error && <p role="status" className="text-xs text-muted">正在读取同步请求…</p>}
    {sync.data && !sync.error && <Reminder page={sync.data} />}
    {sync.data && !sync.data.captured && <p className="text-xs text-muted">{completed ? "此历史执行没有捕获同步请求，不会自动补扫。" : "整理尚未全部完成，未触发同步。"}</p>}
    {sync.data?.items.map((item) => <div key={item.request_id} className="space-y-1 rounded-lg border border-line p-2 text-xs wrap-anywhere">
      <div className="flex flex-wrap items-center gap-2"><Badge tone={item.status === "NEEDS_REVIEW" ? "warn" : "neutral"}>{statuses[item.status]}</Badge><span>{item.directory.absolute_path}</span></div>
      {completed && (item.status === "NO_MATCH" || item.status === "SKIPPED") &&
        <p>本次仅整理，未提交入库。需要生成 STRM 时，请到<a className="text-brand underline" href="#/tasks">同步目录</a>核对覆盖范围并手动扫描，无需重新整理。</p>}
      {completed && item.status === "PENDING" && <p>整理已完成，等待后台提交入库。可以离开本页。</p>}
      {completed && item.status === "NEEDS_REVIEW" && <p className="text-warn">入库需要核对，请先确认目录和任务归属，不要重复整理。</p>}
      <details className="text-muted"><summary className="cursor-pointer">交接详情</summary>目录 ID：{item.directory.directory_id}{item.task && ` · 原任务：${item.task.task_id}`}</details>
      {completed && (item.library_request?.state === "failed" || item.sync_run?.status === "ABORTED_ERROR") &&
        <p className="font-medium text-warn">整理已完成 · 入库失败。请核对下方入库记录，无需重新归档。</p>}
      {completed && item.library_request?.state === "succeeded" &&
        <p>整理已完成 · 入库请求已完成。{item.task && !item.sync_run?.archived &&
          <a className="text-brand underline" href={`#/activity/files?task_id=${encodeURIComponent(item.task.task_id)}`}>查看该目录的媒体文件</a>}</p>}
      {item.issue_code && <p className="text-warn">{issues[item.issue_code] || "请查看请求记录并核对"}</p>}
      {item.task && item.library_request && <p><a className="text-brand underline" href={`#/tasks/${item.task.task_id}/sync?request_id=${item.request_id}`}>查看入库请求 · {item.library_request.state === "needs_review" ? "需要核对" : item.library_request.state === "cancelled" ? "已取消" : item.library_request.state === "failed" ? "执行失败" : item.library_request.state === "succeeded" ? "已完成" : "等待或运行中"}</a></p>}
      {item.sync_run?.archived ? <p>{runStatuses[item.sync_run.status] || item.sync_run.status} · 同步任务已删除</p> : item.sync_run && <p><a className="text-brand underline" href={`#/activity/runs?run_id=${encodeURIComponent(item.sync_run.id)}`}>{runStatuses[item.sync_run.status] || item.sync_run.status} · 查看同步运行</a></p>}
    </div>)}
    <div className="flex flex-wrap gap-2"><Button size="sm" variant="ghost" onClick={() => void sync.reload()}>刷新同步状态</Button><Button size="sm" variant="ghost" disabled={after === -1} onClick={() => setAfter(-1)}>同步第一页</Button><Button size="sm" variant="ghost" disabled={sync.data?.next_step == null} onClick={() => { if (sync.data?.next_step != null) setAfter(sync.data.next_step); }}>下一页同步</Button></div>
  </div>;
}
