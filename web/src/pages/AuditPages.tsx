import { Button } from "../components/ui/Button";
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
    limit: "200",
    ...(task ? { task_id: task } : {}),
    ...(cursors.at(-1) ? { after: cursors.at(-1)! } : {}),
  });
  const pending = usePollingQuery<Pending[]>(
    call,
    "/api/v1/pending-deletes?" + params,
    seconds,
  );
  const { act } = usePageAction(pending.reload);
  return (
    <>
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
        pending={pending.data || []}
        tasks={tasks.data || []}
        call={call}
        act={act}
        reload={pending.reload}
      />
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        <Button
          variant="secondary"
          disabled={cursors.length === 1}
          onClick={() => setCursors((v) => v.slice(0, -1))}
        >
          上一页审批
        </Button>
        <span className="text-xs">每页最多 200 项</span>
        <Button
          variant="secondary"
          disabled={pending.data?.length !== 200}
          onClick={() => setCursors((v) => [...v, pending.data!.at(-1)!.id])}
        >
          下一页审批
        </Button>
      </div>
    </>
  );
}
