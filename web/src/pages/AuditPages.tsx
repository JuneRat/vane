import { Button } from "../components/ui/Button";
import { Field, Select } from "../components/ui/FormControls";
import { useState } from "react";
import { useConsole, usePageAction } from "../lib/console";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { navigate, useRoute } from "../lib/router";
import { ManagedFiles } from "./ManagedFilesPage";
import { RunHistory } from "../components/domain/RunDetailPanel";
import { Approvals } from "./ApprovalsPage";
import type { Task, Pending } from "../api";
export function FilesPage() {
  const { call, seconds } = useConsole();
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const { act, revision } = usePageAction(tasks.reload);
  return (
    <ManagedFiles
      call={call}
      act={act}
      tasks={tasks.data || []}
      revision={revision}
      pollSeconds={seconds}
      onRuns={() => navigate("runs")}
    />
  );
}
export function RunsPage() {
  const { call, seconds } = useConsole();
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const { act, revision } = usePageAction(tasks.reload);
  return (
    <RunHistory
      call={call}
      act={act}
      tasks={tasks.data || []}
      revision={revision}
      pollSeconds={seconds}
    />
  );
}
export function ApprovalsPage() {
  const route = useRoute();
  const task = route.query.get("task_id") || "";
  return <ApprovalList key={task} task={task} />;
}
function ApprovalList({ task }: { task: string }) {
  const { call, seconds } = useConsole();
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const [cursors, setCursors] = useState<string[]>([""]);
  const params = new URLSearchParams({
    limit: "201",
    ...(task ? { task_id: task } : {}),
    ...(cursors.at(-1) ? { after: cursors.at(-1)! } : {}),
  });
  const pending = usePollingQuery<Pending[]>(
    call,
    "/api/v1/pending-deletes?" + params,
    cursors.length === 1 ? seconds : 0,
  );
  const { act } = usePageAction(pending.reload);
  const items = pending.data?.slice(0, 200) || [];
  const hasNext = (pending.data?.length || 0) > 200;
  return (
    <>
      <Field className="w-full md:max-w-sm">
        按任务筛选
        <Select aria-label="按任务筛选" value={task} onChange={(event) => navigate("approvals", { task_id: event.target.value })}>
          <option value="">全部任务</option>
          {task && !tasks.data?.some((item) => item.id === task) && <option value={task}>名称未知（{task}）</option>}
          {tasks.data?.map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}
        </Select>
      </Field>
      {tasks.error && <p role="alert" className="text-sm text-warn">任务名称读取失败：{tasks.error}</p>}
      <p className="text-xs text-muted">驳回所选会保留本地文件，并开启删除保护；远端文件重新出现后会解除保护。</p>
      {task && (
        <p
          role="status"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          正在查看任务「{tasks.data?.find((t) => t.id === task)?.name || task}
          」的待审批删除。{" "}
          <a
            className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent text-accent hover:underline"
            href="#/approvals"
          >
            查看全部待审批
          </a>
        </p>
      )}
      {pending.error && (
        <p
          role="alert"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          数据可能过期：{pending.error}
        </p>
      )}
      <Approvals
        pending={items}
        tasks={tasks.data || []}
        call={call}
        act={act}
        reload={pending.reload}
      />
      {(cursors.length > 1 || hasNext) && <div className="my-3 flex flex-wrap items-center gap-2.5">
        <Button
          variant="secondary"
          disabled={pending.loading || cursors.length === 1}
          onClick={() => setCursors((v) => v.slice(0, -1))}
        >
          上一页审批
        </Button>
        <span className="text-xs">每页最多 200 项</span>
        <Button
          variant="secondary"
          disabled={pending.loading || !!pending.error || !hasNext}
          onClick={() => setCursors((v) => [...v, items[199].id])}
        >
          下一页审批
        </Button>
      </div>}
      {cursors.length > 1 && <p className="text-xs text-muted">查看历史页期间暂停自动刷新，可使用顶栏手动刷新。</p>}
    </>
  );
}
