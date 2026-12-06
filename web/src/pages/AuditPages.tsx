import { Button } from "../components/ui/Button";
import { Badge } from "../components/ui/Badge";
import { SegmentedControl } from "../components/ui/Tabs";
import { Field, Select } from "../components/ui/FormControls";
import { useState } from "react";
import { useConsole, usePageAction } from "../lib/console";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { navigate, useRoute } from "../lib/router";
import { resolveRoute } from "../lib/navigation";
import { ManagedFiles } from "./ManagedFilesPage";
import { RunHistory } from "../components/domain/RunDetailPanel";
import { Approvals } from "./ApprovalsPage";
import { LogsPage } from "./LogsPage";
import type { Task, Pending } from "../api";

export function ActivityPage() {
  const { overview } = useConsole();
  const route = useRoute();
  const sub = resolveRoute(route).sub;
  const counts = overview?.counts;
  const pos = (k: string) => counts?.[k] && counts[k] !== "0";

  return (
    <div className="space-y-5">
      <SegmentedControl
        label="活动与文件视图"
        value={sub}
        onChange={(next) => navigate(`activity/${next}`)}
        items={[
          [
            "runs",
            "运行记录",
            pos("active_runs") ? <Badge tone="info">{counts!.active_runs}</Badge> : null,
          ],
          [
            "files",
            "托管文件",
            pos("conflict_files") ? (
              <Badge tone="danger">{counts!.conflict_files}</Badge>
            ) : null,
          ],
          [
            "approvals",
            "删除审批",
            pos("pending_deletes") ? (
              <Badge tone="warn">{counts!.pending_deletes}</Badge>
            ) : null,
          ],
          ["logs", "实时日志"],
        ]}
      />
      {sub === "files" ? (
        <FilesPage key={route.key} />
      ) : sub === "approvals" ? (
        <ApprovalsPage />
      ) : sub === "logs" ? (
        <LogsPage key={route.key} />
      ) : (
        <RunsPage key={route.key} />
      )}
    </div>
  );
}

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
      onRuns={() => navigate("activity/runs")}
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
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Field className="w-full sm:max-w-xs">
          <Select
            aria-label="按任务筛选"
            value={task}
            onChange={(event) =>
              navigate("activity/approvals", { task_id: event.target.value })
            }
          >
            <option value="">全部任务的待审批删除</option>
            {task && !tasks.data?.some((item) => item.id === task) && (
              <option value={task}>名称未知（{task}）</option>
            )}
            {tasks.data?.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name}
              </option>
            ))}
          </Select>
        </Field>
        {task && (
          <Button
            variant="ghost"
            size="sm"
            onClick={() => navigate("activity/approvals")}
          >
            查看全部待审批
          </Button>
        )}
      </div>

      {pending.error && (
        <p role="alert" className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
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

      {(cursors.length > 1 || hasNext) && (
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted">
          <span>
            每页最多 200 项{cursors.length > 1 ? "（翻页期间暂停自动刷新）" : ""}
          </span>
          <div className="flex items-center gap-1.5">
            <Button
              variant="secondary"
              size="sm"
              disabled={pending.loading || cursors.length === 1}
              onClick={() => setCursors((v) => v.slice(0, -1))}
            >
              上一页
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={pending.loading || !!pending.error || !hasNext}
              onClick={() => setCursors((v) => [...v, items[199].id])}
            >
              下一页
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
