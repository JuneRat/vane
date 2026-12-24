import type { Call } from "../../api";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { executionStatuses, type OrganizerExecution } from "./organizer";
import { OrganizerSyncView } from "./OrganizerSyncView";

const failures: Record<string, string> = {
  facts_changed: "目录内容与计划不符",
  uncertain_write: "写入结果未知，可直接终止并解除占用后重新预演",
  root_changed: "规则、账号或目录已变化",
  read_failed: "目录事实读取失败",
  rate_limited: "上游限流",
  upstream_refused: "上游明确拒绝",
  admission_denied: "写入准入已关闭",
};
const stepStatuses: Record<string, string> = {
  PENDING: "待执行",
  IN_FLIGHT: "已派发，待核对",
  RECEIVED: "已受理，待统一核验",
  VERIFIED: "已核验",
  REFUSED: "已拒绝",
};

export function OrganizerExecutionView({
  id,
  call,
  busy,
  work,
}: {
  id: string;
  call: Call;
  busy: boolean;
  work: (key: string, fn: (signal: AbortSignal) => Promise<void>) => Promise<void>;
}) {
  const { seconds, idlePaused } = useConsole();
  const execution = usePollingQuery<OrganizerExecution>(
    call,
    `/api/v1/organizer/executions/${id}`,
    value => seconds || (idlePaused && value && ["PENDING", "RUNNING"].includes(value.status)) ? 3 : 0,
    undefined,
    (value) => !!value.disposition || ["COMPLETED", "FAILED", "CANCELLED"].includes(value.status),
  );
  const e = execution.data;
  const revision = e ? Number(e.revision) : NaN;
  const terminal = !!e?.disposition || e?.status === "COMPLETED" || e?.status === "FAILED";
  const inFlight = e?.steps.filter(s => s.status === "IN_FLIGHT").length ?? 0;
  const received = e?.steps.filter(s => s.status === "RECEIVED").length ?? 0;
  const hasInFlight = inFlight > 0;
  return (
    <Card
      title="整理执行记录"
      description="以持久化记录为准。若执行中断或卡住，可刷新核对继续，或直接终止并解除占用后重新预演。"
    >
      {execution.error && (
        <p role="alert" className="text-xs text-danger wrap-anywhere">
          {execution.error}
        </p>
      )}
      {e ? (
        <div className="space-y-3" aria-label="整理执行进度">
          <div className="flex flex-wrap gap-2">
            <Badge
              tone={
                e.status === "COMPLETED"
                  ? "good"
                  : e.status === "NEEDS_REVIEW" || e.status === "FAILED"
                    ? "warn"
                    : "neutral"
              }
            >
              {executionStatuses[e.status]}
            </Badge>
            <span className="text-xs text-muted">
              已核验 {e.steps.filter((s) => s.status === "VERIFIED").length} / {e.steps.length} 步
              {received > 0 && ` · 已受理待核验 ${received} 步`}
              {` · 修订 ${e.revision}`}
              {!e.disposition && inFlight > 1 && ` · 同批 ${inFlight} 项待核验`}
            </span>
          </div>
          <p className="text-xs text-muted wrap-anywhere">
            执行 ID：<code>{id}</code> · 环境：{e.environment}
          </p>
          {e.disposition && (
            <p role="status" className="text-xs text-warn">
              剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。
            </p>
          )}
          {e.rule_active === false && !e.disposition && (
            <p className="text-xs text-warn">
              规则已停用或退役，不能继续写入；如需解除同步占用，请终止剩余计划。
            </p>
          )}
          {e.failure && <p className="text-xs text-warn">{failures[e.failure] || e.failure}</p>}
          {!terminal && (
            <p className="text-xs text-muted">
              请求取消仅停止后续步骤，保留已完成效果；解除同步占用请点击“终止并解除占用”。
            </p>
          )}
          {e.cancel_requested && !terminal && (
            <p role="status" className="text-xs text-warn">
              取消请求已保存，当前安全步骤核对后停止。解除占用请终止剩余计划。
            </p>
          )}
          <div className="flex flex-wrap gap-2">
            <Button size="sm" variant="secondary" disabled={busy} onClick={() => void execution.reload()}>
              刷新执行状态
            </Button>
            {!terminal && !hasInFlight && (
              <Button
                size="sm"
                variant="secondary"
                disabled={busy || e.cancel_requested}
                onClick={() =>
                  void work(id, async (signal) => {
                    await call(`/api/v1/organizer/executions/${id}/cancel`, "POST", {}, signal);
                    await execution.reload();
                  })
                }
              >
                请求取消整理
              </Button>
            )}
            {!terminal && (
              <Button
                size="sm"
                disabled={busy || !e.write_enabled || e.environment !== "OPEN115"}
                onClick={async () => {
                  if (
                    !(await confirmAction(
                      "核对当前云端事实并继续此执行？已派发的步骤会先按实际结果核对，不会盲目重复。",
                    ))
                  )
                    return;
                  await work(id, async (signal) => {
                    await call(`/api/v1/organizer/executions/${id}/resume`, "POST", {}, signal);
                    await execution.reload();
                  });
                }}
              >
                核对并继续
              </Button>
            )}
            {!e.disposition &&
              e.status !== "COMPLETED" &&
              e.journal_hash &&
              Number.isSafeInteger(revision) && (
                <Button
                  size="sm"
                  variant="danger"
                  disabled={busy}
                  onClick={async () => {
                    if (
                      !(await confirmAction(
                        "永久终止剩余计划并解除此执行的同步占用？已完成的云端移动或改名保留，之后可重新预演收件箱。",
                      ))
                    )
                      return;
                    await work(id, async (signal) => {
                      await call(
                        `/api/v1/organizer/executions/${id}/disposition`,
                        "POST",
                        {
                          kind: "abandon_remaining",
                          expected_revision: revision,
                          expected_journal_hash: e.journal_hash,
                        },
                        signal,
                      );
                      await execution.reload();
                    });
                  }}
                >
                  终止并解除占用
                </Button>
              )}
          </div>
          <ol className="space-y-2 text-xs">
            {e.commands.map((command, index) => (
              <li key={index} className="rounded-lg border border-line p-2 wrap-anywhere">
                <span className="text-muted">
                  {index + 1}. {stepStatuses[e.steps[index]?.status] || e.steps[index]?.status} ·{" "}
                </span>
                {command.kind === "CREATE_DIRECTORY"
                  ? `新建目录 ${command.name}`
                  : command.kind === "MOVE_FILE"
                    ? `移动文件 ${command.file_id}`
                    : command.kind === "RECYCLE" ? `移入 115 回收站 ${command.file_id}`
                    : command.kind === "MOVE_TO_TRASH"
                      ? `移入回收目录 ${command.file_id} → ${command.trash_dir_id}`
                      : `改名 ${command.file_id} → ${command.name}`}
                {e.steps[index]?.created_id && (
                  <span className="text-muted"> · 目录 ID：{e.steps[index].created_id}</span>
                )}
              </li>
            ))}
          </ol>
          <OrganizerSyncView key={id} id={id} call={call} completed={e.status === "COMPLETED"} />
        </div>
      ) : (
        <p role="status" className="text-xs text-muted">
          正在读取执行记录…
        </p>
      )}
    </Card>
  );
}
