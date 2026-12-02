import { useState } from "react";
import { base, type Action, type Call, type Pending, type Task } from "./api";

type Actions = { call: Call; act: Action; reload: () => Promise<void> };
type Report = {
  resolved: string[];
  cancelled_reappeared: string[];
  skipped_stale: { id: string; reason: string }[];
  left_pending: number;
  aborted: string | null;
};

function TaskApprovals({
  taskId,
  name,
  entries,
  call,
  act,
  reload,
}: Actions & {
  taskId: string;
  name: string;
  entries: Pending[];
}) {
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [skip, setSkip] = useState(false);
  const picked = entries.filter((p) => selected.has(p.id));
  const all = picked.length === entries.length;

  function review(approve: boolean) {
    const ids = picked.map((p) => p.id);
    if (!ids.length) return;
    const target =
      ids.length === 1 ? picked[0].local_rel_path : ids.length + " 个文件";
    if (approve && !confirm("批准删除「" + name + "」中的 " + target + "？"))
      return;
    if (
      approve &&
      skip &&
      !confirm("跳过远端复核，直接按当前记录删除 " + target + "？")
    )
      return;
    void act(async () => {
      setSkip(false);
      let report: Report;
      try {
        report = await call<Report>(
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
    <section className="panel" aria-labelledby={"approval-" + taskId}>
      <h2 id={"approval-" + taskId}>
        {name} <em>{entries.length} 项待审批</em>
      </h2>
      <div className="approval-tools">
        <label className="check">
          <input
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
        </label>
        <span>已选 {picked.length} 项</span>
        <label className="check">
          <input
            type="checkbox"
            checked={skip}
            onChange={(e) => setSkip(e.target.checked)}
          />
          跳过远端复核
        </label>
        <button
          className="quiet"
          disabled={!picked.length}
          onClick={() => review(false)}
        >
          驳回所选
        </button>
        <button
          className="danger"
          disabled={!picked.length}
          onClick={() => review(true)}
        >
          批准删除所选
        </button>
      </div>
      {entries.map((p) => (
        <label className="approval" key={p.id}>
          <input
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
          <span>
            {p.local_rel_path}
            <small>{p.file_id}</small>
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
  if (!pending.length) return <p className="empty">当前没有待审批的删除。</p>;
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
