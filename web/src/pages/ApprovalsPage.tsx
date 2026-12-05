import { Button } from "../components/ui/Button";
import { Input, Field } from "../components/ui/FormControls";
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
        // Each file commits independently. Reconcile the list before offering a retry.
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
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-labelledby={"approval-" + taskId}
    >
      <h2 className="text-lg font-semibold" id={"approval-" + taskId}>
        {name}{" "}
        <em className="text-xs font-normal text-muted not-italic">
          本页 {entries.length} 项待审批
        </em>
      </h2>
      <div className="flex flex-wrap items-center gap-3">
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
          全选当前显示项
        </Field>
        <span>已选 {picked.length} 项</span>
        <Field inline>
          <Input
            type="checkbox"
            checked={skip}
            onChange={(e) => setSkip(e.target.checked)}
          />
          跳过远端复核
        </Field>
        <Button
          variant="secondary"
          disabled={busy || !picked.length}
          onClick={() => review(false)}
        >
          驳回所选
        </Button>
        <Button
          variant="danger"
          disabled={busy || !picked.length}
          onClick={() => review(true)}
        >
          批准删除所选
        </Button>
      </div>
      {entries.map((p) => (
        <label
          className="flex flex-row items-center gap-3 border-t border-line py-3 text-sm font-medium text-muted"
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
          <span className="wrap-anywhere">
            {p.local_rel_path}
            <small className="block font-normal wrap-anywhere text-xs text-muted">
              {p.file_id}
            </small>
          </span>
        </label>
      ))}
    </section>
  );
}

export function Approvals({
  pending,
  tasks,
  ...actions
}: Actions & { pending: Pending[]; tasks: Task[] }) {
  if (!pending.length)
    return (
      <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
        当前没有待审批的删除。
      </p>
    );
  const groups = new Map<string, Pending[]>();
  for (const p of pending) {
    const entries = groups.get(p.task_id);
    if (entries) entries.push(p);
    else groups.set(p.task_id, [p]);
  }
  return (
    <>
      {Array.from(groups, ([id, entries]) => (
        <TaskApprovals
          key={id}
          taskId={id}
          name={tasks.find((t) => t.id === id)?.name ?? id}
          entries={entries}
          {...actions}
        />
      ))}
    </>
  );
}
