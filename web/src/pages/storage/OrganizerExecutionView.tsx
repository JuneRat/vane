import { useState } from "react";
import type { Call } from "../../api";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { executionStatuses, type OrganizerExecution } from "./organizer";
import { OrganizerSyncView } from "./OrganizerSyncView";
import { OrganizerReviewView, ReviewEvidence } from "./OrganizerReviewView";

type Audit = { checkpoints: { revision: string; status: OrganizerExecution["status"]; recorded_at: string; details_archived_at?: string | null; detail: unknown }[]; controls: { kind: string; recorded_at: string }[]; next_revision: string | null };
const failures: Record<string, string> = { facts_changed: "目录内容与计划不符", uncertain_write: "写入结果未知，需要人工核对", root_changed: "规则、账号或目录已变化", read_failed: "目录事实读取失败", rate_limited: "上游限流", upstream_refused: "上游明确拒绝", admission_denied: "写入准入已关闭" };
const stepStatuses: Record<string, string> = { PENDING: "待执行", IN_FLIGHT: "已派发，待核对", VERIFIED: "已核验", REFUSED: "已拒绝" };

export function OrganizerExecutionView({ id, call, busy, work }: { id: string; call: Call; busy: boolean; work: (key: string, fn: (signal: AbortSignal) => Promise<void>) => Promise<void> }) {
  const { seconds } = useConsole();
  const execution = usePollingQuery<OrganizerExecution>(
    call, `/api/v1/organizer/executions/${id}`, seconds ? 3 : 0, undefined,
    value => !!value.disposition || ["COMPLETED", "FAILED", "CANCELLED"].includes(value.status),
  );
  const [showAudit, setShowAudit] = useState(false);
  const [after, setAfter] = useState("-1");
  const audit = usePollingQuery<Audit>(call, showAudit ? `/api/v1/organizer/executions/${id}/audit?after_revision=${after}&limit=50` : null);
  const e = execution.data;
  const revision = e ? Number(e.revision) : NaN;
  const terminal = !!e?.disposition || e?.status === "COMPLETED" || e?.status === "FAILED";
  const reviewOnly = e?.status === "NEEDS_REVIEW" || e?.failure === "uncertain_write";
  return <Card title="整理执行记录" description="以持久化记录为准。服务重启后需显式核对并继续，未知结果会停止写入。">
    {(execution.error || audit.error) && <p role="alert" className="text-xs text-danger wrap-anywhere">{execution.error || audit.error}</p>}
    {e ? <div className="space-y-3" aria-label="整理执行进度">
      <div className="flex flex-wrap gap-2"><Badge tone={e.status === "COMPLETED" ? "good" : e.status === "NEEDS_REVIEW" || e.status === "FAILED" ? "warn" : "neutral"}>{executionStatuses[e.status]}</Badge><span className="text-xs text-muted">已核验 {e.steps.filter((s) => s.status === "VERIFIED").length} / {e.steps.length} 步 · 修订 {e.revision}</span></div>
      <p className="text-xs text-muted wrap-anywhere">执行 ID：<code>{id}</code> · 环境：{e.environment}</p>
      {e.disposition && <p role="status" className="text-xs text-warn">剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。</p>}
      {e.disposition?.review && <ReviewEvidence review={e.disposition.review} />}
      {e.rule_active === false && !e.disposition && <p className="text-xs text-warn">规则已停用或退役，不能继续写入；原执行与占用仍保留。</p>}
      {e.failure && <p className="text-xs text-warn">{failures[e.failure] || e.failure}</p>}
      {!terminal && !reviewOnly && <p className="text-xs text-muted">请求取消仅停止后续步骤，保留已完成效果和持久占用。未知写入须先核验，不能用取消当作回滚。</p>}
      {e.cancel_requested && !terminal && <p role="status" className="text-xs text-warn">取消请求已保存，当前安全步骤核对后停止。已完成效果和持久占用保留；核对后可显式恢复，解除占用需终止剩余计划。</p>}
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="secondary" disabled={busy} onClick={() => void execution.reload()}>刷新执行状态</Button>
        {!terminal && !reviewOnly && <Button size="sm" variant="secondary" disabled={busy || e.cancel_requested} onClick={() => void work(id, async (signal) => { await call(`/api/v1/organizer/executions/${id}/cancel`, "POST", {}, signal); await execution.reload(); })}>请求取消整理</Button>}
        {!terminal && !reviewOnly && <Button size="sm" disabled={busy || !e.write_enabled || e.environment !== "OPEN115"} onClick={async () => { if (!await confirmAction("核对当前云端事实并继续此执行？已派发的未知写入会保留待核对状态，不会盲目重复。")) return; await work(id, async (signal) => { await call(`/api/v1/organizer/executions/${id}/resume`, "POST", {}, signal); await execution.reload(); }); }}>核对并继续</Button>}
        {!e.disposition && e.status !== "COMPLETED" && e.journal_hash && Number.isSafeInteger(revision) && !e.steps.some((s) => s.status === "IN_FLIGHT") && <Button size="sm" variant="danger" disabled={busy} onClick={async () => { if (!await confirmAction("永久终止剩余计划并解除此执行占用？保留已核验效果和完整记录，此执行不能再恢复。")) return; await work(id, async (signal) => { await call(`/api/v1/organizer/executions/${id}/disposition`, "POST", {kind: "abandon_remaining", expected_revision: revision, expected_journal_hash: e.journal_hash}, signal); await execution.reload(); }); }}>终止剩余计划</Button>}
        <Button size="sm" variant="ghost" onClick={() => setShowAudit((v) => !v)}>{showAudit ? "收起逐步审计" : "查看逐步审计"}</Button>
      </div>
      {!e.disposition && e.environment === "OPEN115" && (e.status === "RUNNING" || e.status === "NEEDS_REVIEW") && e.steps.some((s) => s.status === "IN_FLIGHT") && <OrganizerReviewView key={`review-${id}`} execution={e} call={call} busy={busy} work={work} reload={execution.reload} />}
      <ol className="space-y-2 text-xs">{e.commands.map((command, index) => <li key={index} className="rounded-lg border border-line p-2 wrap-anywhere"><span className="text-muted">{index + 1}. {stepStatuses[e.steps[index]?.status] || e.steps[index]?.status} · </span>{command.kind === "CREATE_DIRECTORY" ? `新建目录 ${command.name}` : command.kind === "MOVE_FILE" ? `移动文件 ${command.file_id}` : `改名 ${command.file_id} → ${command.name}`}{e.steps[index]?.created_id && <span className="text-muted"> · 目录 ID：{e.steps[index].created_id}</span>}</li>)}</ol>
      {showAudit && <div className="space-y-2" aria-label="整理逐步审计"><p className="text-xs text-muted">每页最多 50 个状态检查点。控制请求显示最近 100 条。</p>{audit.data?.controls.map((control, index) => <p key={index} className="text-xs text-secondary">{control.recorded_at} · {control.kind === "CANCEL_REQUESTED" ? "请求取消" : "请求恢复"}</p>)}{audit.data?.checkpoints.map((entry) => <details key={entry.revision} className="rounded-lg border border-line p-2 text-xs"><summary>{entry.recorded_at} · 修订 {entry.revision} · {executionStatuses[entry.status]}</summary><pre className="mt-2 whitespace-pre-wrap wrap-anywhere text-muted">{entry.details_archived_at ? "已按保留策略归档明细，修订与摘要仍保留。" : JSON.stringify(entry.detail, null, 2)}</pre></details>)}<div className="flex gap-2"><Button size="sm" variant="ghost" disabled={after === "-1"} onClick={() => setAfter("-1")}>回到第一页</Button><Button size="sm" variant="ghost" disabled={audit.data?.checkpoints.length !== 50 || !audit.data.next_revision} onClick={() => setAfter(audit.data!.next_revision!)}>下一页审计</Button></div></div>}
      <OrganizerSyncView key={id} id={id} call={call} completed={e.status === "COMPLETED"} />
    </div> : <p role="status" className="text-xs text-muted">正在读取执行记录…</p>}
  </Card>;
}
