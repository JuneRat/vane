import { ActivityFeed } from "./ActivityFeed";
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
import { MediaPage } from "./media/MediaPage";
import { LogsPage } from "./LogsPage";
import type { Task, Pending } from "../api";

export function ActivityPage() {
  const { overview } = useConsole();
  const route = useRoute();
  const sub = resolveRoute(route).sub;
  if (sub === "approvals") return <ApprovalsPage />;
  const technical = sub === "logs" || sub === "diagnostics";
  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SegmentedControl
          label="活动记录视图"
          value={technical ? "logs" : "feed"}
          onChange={next => navigate(next === "feed" ? "activity" : "activity/" + next)}
          items={[
            ["feed","近期活动"],
            ["logs","底层日志"],
          ]}
        />
        {!technical && <Button variant="secondary" size="sm" onClick={()=>navigate(sub === "runs" ? "activity" : "activity/runs")}>
          {sub === "runs" ? "返回近期活动" : "运行记录"}
          {sub !== "runs" && Number(overview?.counts.active_runs) > 0 && <Badge tone="info">{overview?.counts.active_runs}</Badge>}
        </Button>}
      </div>
      {technical && <SegmentedControl label="排障工具" value={sub}
        onChange={next=>navigate(next === "logs" ? "activity/logs" : "media/diagnostics")}
        items={[["logs","实时日志"],["diagnostics","播放诊断"]]} />}
      {sub === "feed" ? <ActivityFeed key={route.key} initial={route.query.get("kind")} />
        : sub === "diagnostics" ? <MediaPage />
        : sub === "logs" ? <LogsPage key={route.key} />
        : <RunsPage key={route.key} />}
    </div>
  );
}

export function FilesPage() {
  const { call, seconds } = useConsole();
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  return (
    <ManagedFiles
      call={call}
      tasks={tasks.data || []}
      revision={0}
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
