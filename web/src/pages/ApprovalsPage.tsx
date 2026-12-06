import { Button } from "../components/ui/Button";
import { Input, Field } from "../components/ui/FormControls";
import { Badge } from "../components/ui/Badge";
import { Card } from "../components/ui/Card";
import { EmptyState } from "../components/ui/EmptyState";
import { useAsyncAction } from "../hooks/useAsyncAction";
import type { ApprovalReport } from "../api";
import { confirmAction } from "../components/ui/ConfirmDialog";
import { useState } from "react";
import {
  base,
  type Action,
  type Call,
  type Pending,
  type Task,
} from "../api/index";
import { ShieldCheck } from "lucide-react";

type Actions = { call: Call; act: Action; reload: () => Promise<void> };

function TaskApprovals({
  taskId,
  name,
  entries,
  call,
  act: after,
  reload,
}: Actions & {
  taskId: string;
  name: string;
  entries: Pending[];
}) {
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [skip, setSkip] = useState(false);
  const picked = entries.filter((p) => selected.has(p.id));
  const all = picked.length === entries.length;

  async function review(approve: boolean) {
    const ids = picked.map((p) => p.id);
    if (busy || !ids.length) return;
    const target =
      ids.length === 1 ? picked[0].local_rel_path : ids.length + " 个文件";
    if (
      approve &&
      !(await confirmAction(
        "批准删除「" +
          name +
          "」中的 " +
          target +
          "？" +
          (skip ? "此次将跳过远端复核。" : ""),
        { danger: skip },
      ))
    )
      return;
    void act(async () => {
      setSkip(false);
      let report: ApprovalReport;
      try {
        report = await call<ApprovalReport>(
          base + "/pending-deletes/" + (approve ? "approve" : "reject"),
          "POST",
          {
            task_id: taskId,
            ids,
            ...(approve ? { skip_remote_recheck: skip } : {}),
          },
        );
      } catch (e) {
        try {
          await reload();
        } catch {
          throw new Error(
            String(e) + "；列表刷新失败，请先刷新并核对待审批文件。",
          );
        }
        throw e;
      }
      setSelected(new Set());
      const remaining =
        ids.length -
        report.resolved.length -
        report.cancelled_reappeared.length -
        report.skipped_stale.length -
        report.left_pending;
      const outcomes = [
        (approve ? "已批准删除 " : "已驳回 ") + report.resolved.length,
        "远端重现并撤销 " + report.cancelled_reappeared.length,
        "记录已变化并跳过 " + report.skipped_stale.length,
        "仍待审批 " + report.left_pending,
      ];
      if (remaining > 0) outcomes.push("未返回结果 " + remaining);
      if (report.aborted) outcomes.push("复核中止：" + report.aborted);
      return name + " · " + outcomes.join("，");
    }, "审批完成");
  }

  return (
    <Card
      flush
      title={
        <span className="inline-flex items-center gap-2" id={"approval-" + taskId}>
          <span>{name}</span>
          <Badge tone="warn" dot>
            {entries.length} 项待审批
          </Badge>
        </span>
      }
      actions={
        <div className="flex flex-wrap items-center gap-2">
          <Field inline>
            <Input
              type="checkbox"
              checked={skip}
              onChange={(e) => setSkip(e.target.checked)}
            />
            <span className="text-xs text-secondary">跳过远端复核</span>
          </Field>
          <Button
            variant="secondary"
            size="sm"
            disabled={busy || !picked.length}
            onClick={() => review(false)}
          >
            驳回并保护 ({picked.length})
          </Button>
          <Button
            variant="danger"
            size="sm"
            disabled={busy || !picked.length}
            onClick={() => review(true)}
          >
            批准删除 ({picked.length})
          </Button>
        </div>
      }
    >
      <div className="flex items-center justify-between border-b border-line bg-subtle/40 px-4 py-2 text-xs">
        <Field inline>
          <Input
            type="checkbox"
            checked={all}
            ref={(node) => {
              if (node) node.indeterminate = !all && picked.length > 0;
            }}
            onChange={() =>
              setSelected(new Set(all ? [] : entries.map((p) => p.id)))
            }
          />
          <span className="text-xs font-medium text-ink">
            全选本页（已选 {picked.length} / {entries.length}）
          </span>
        </Field>
        <span className="text-[11px] text-muted">
          驳回保留本地文件并开启删除保护
        </span>
      </div>
      <div className="divide-y divide-line">
        {entries.map((p) => (
          <label
            className="flex cursor-pointer items-center gap-3 px-4 py-2.5 text-xs transition-colors hover:bg-subtle/40"
            key={p.id}
          >
            <Input
              type="checkbox"
              checked={selected.has(p.id)}
              onChange={(e) => {
                const checked = e.target.checked;
                setSelected((current) => {
                  const next = new Set(current);
                  if (checked) next.add(p.id);
                  else next.delete(p.id);
                  return next;
                });
              }}
            />
            <span className="min-w-0 flex-1">
              <span className="block text-[13px] font-medium text-ink wrap-anywhere">
                {p.local_rel_path}
              </span>
              <code className="font-mono text-[11px] text-muted">{p.file_id}</code>
            </span>
          </label>
        ))}
      </div>
    </Card>
  );
}

export function Approvals({
  pending,
  tasks,
  ...actions
}: Actions & { pending: Pending[]; tasks: Task[] }) {
  if (!pending.length)
    return (
      <Card>
        <EmptyState
          icon={ShieldCheck}
          title="没有待审批的删除请求"
          description="当扫描缺失数量超出安全删除预算时，本地受管文件会自动冻结并在此等待人工审批。"
        />
      </Card>
    );
  const groups = new Map<string, Pending[]>();
  for (const p of pending) {
    const entries = groups.get(p.task_id);
    if (entries) entries.push(p);
    else groups.set(p.task_id, [p]);
  }
  return (
    <div className="space-y-4">
      {Array.from(groups, ([id, entries]) => (
        <TaskApprovals
          key={id}
          taskId={id}
          name={tasks.find((t) => t.id === id)?.name ?? id}
          entries={entries}
          {...actions}
        />
      ))}
    </div>
  );
}
