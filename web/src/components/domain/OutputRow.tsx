import { useState } from "react";
import type { Call, DiagnosticCheck, Task } from "../../api";
import { diagnosticStatuses, diagnosticTones } from "../../lib/labels";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { href } from "../../lib/router";
import { Badge } from "../ui/Badge";
import { Button, ButtonLink } from "../ui/Button";

export function probeOutput(call: Call, task: Task) {
  return call<DiagnosticCheck>(
    "/api/v1/sync-tasks/" + task.id + "/diagnostics/filesystem", "POST",
    { expected_local_root: task.local_root },
  );
}

export function OutputRow({ task, current, call, initialCheck, onRetry }: {
  task: Task;
  current: boolean;
  call: Call;
  initialCheck?: DiagnosticCheck;
  onRetry?: () => void;
}) {
  const [check, setCheck] = useState<DiagnosticCheck | null>(initialCheck ?? null);
  const { act, busy } = useAsyncAction(async () => {});
  function probe() {
    void act(async () => {
      onRetry?.();
      setCheck(null);
      setCheck(await probeOutput(call, task));
    }, "");
  }
  return <div className="space-y-2 border-t border-line pt-3">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div className="min-w-0 text-sm wrap-anywhere">
        {task.name} · {task.source_task_id ? "独立输出" : "来源同步目录"}{!task.enabled && " · 已停用"}
        <p className="text-xs text-muted">{task.local_root} · {task.summary?.bound_servers?.map(s => s.name).join("、") || `已绑定 ${task.summary?.server_count || 0} 个实例`}</p>
      </div>
      <div className="flex flex-wrap gap-2">
        <Button type="button" size="sm" variant="secondary" loading={busy}
          aria-label={`目录自检 ${task.name}`} onClick={probe}>{busy ? "检查中…" : "目录自检"}</Button>
        {!current && <ButtonLink size="sm" variant="ghost" href={href(`tasks/${task.id}/media`)}>管理绑定</ButtonLink>}
      </div>
    </div>
    {check && <div role="status" className="space-y-1 text-xs wrap-anywhere">
      <Badge tone={diagnosticTones[check.status]}>{diagnosticStatuses[check.status]}</Badge>{" "}
      {check.detail}
      {check.advice && <p className="text-secondary">{check.advice}</p>}
    </div>}
  </div>;
}
