import { formatError } from "../../lib/format";
import { DataList } from "../ui/DataList";
import { Button, ButtonLink } from "../ui/Button";
import { Select, Field } from "../ui/FormControls";
import { Badge } from "../ui/Badge";
import { Card } from "../ui/Card";
import { Drawer } from "../ui/Drawer";
import { EmptyState } from "../ui/EmptyState";
import { Progress } from "../ui/Progress";
import { confirmAction } from "../ui/ConfirmDialog";
import { FileButton } from "./FileDrawer";
import { modes, runTones, runStatuses } from "../../lib/labels";
import { href, navigate, parseRoute } from "../../lib/router";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useCallback, useEffect, useState } from "react";
import {
  base,
  date,
  type Call,
  type Action,
  type Run,
  type Task,
} from "../../api/index";
import { ChevronRight, History, RefreshCw, Square } from "lucide-react";

const counters = {
  repair_skipped: "修复跳过",
  dirs: "扫描目录",
  directory_requests: "目录请求",
  event_hints: "批次事件数",
  event_merged: "合并省去核对",
  pages: "列举页数",
  remote_files: "纳入扫描文件",
  created: "新增",
  adopted: "接管已有",
  moved: "移动",
  updated: "更新",
  rewritten: "重写",
  conflicts_create: "创建冲突",
  conflicts_move: "移动冲突",
  frozen: "冻结待审",
  deleted: "已删除",
  cross_root_skipped: "跨根跳过",
  unknown_parent_skipped: "父目录未知",
  download_failures: "下载失败",
  fs_errors: "文件操作失败",
  samples_skipped: "跳过样片",
  skipped_no_play_key: "缺少播放键",
  unsupported_renames: "不支持的移动",
  intents_converged: "恢复文件操作",
  unfrozen: "解除冻结",
  conflict_create_expired: "过期创建冲突",
  missing_advanced: "缺失推进",
  empty_dirs_removed: "清理空目录",
  temp_files_swept: "清理临时文件",
  backfilled_dirs: "补录目录",
  truncated_dirs: "达上限目录",
};

function elapsed(run: Run) {
  if (!run.finished_at) return run.status === "RUNNING" ? "运行中" : "—";
  const ms = Date.parse(run.finished_at) - Date.parse(run.started_at);
  if (!Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) return "< 1s";
  const seconds = Math.floor(ms / 1000);
  const hours = Math.floor(seconds / 3600),
    minutes = Math.floor(seconds / 60) % 60;
  return [
    hours && `${hours}h`,
    (hours || minutes) && `${minutes}m`,
    `${seconds % 60}s`,
  ]
    .filter(Boolean)
    .join(" ");
}

export function Runs({
  runs,
  tasks,
  call,
  act,
  pollSeconds = 0,
}: {
  runs: Run[];
  tasks: Task[];
  call?: Call;
  act?: Action;
  pollSeconds?: number;
}) {
  const [openId, setOpenId] = useState(parseRoute().query.get("run_id") || "");
  const [details, setDetails] = useState<Record<string, Run>>({});
  const receive = useCallback(
    (run: Run) =>
      setDetails((previous) =>
        Object.fromEntries(
          [
            ...Object.entries(previous).filter(([id]) => id !== run.id),
            [run.id, run],
          ].slice(-20),
        ),
      ),
    [],
  );

  const selectedRun = runs.find((r) => r.id === openId);
  const resolvedSelected = selectedRun
    ? newerRun(selectedRun, details[selectedRun.id])
    : undefined;

  if (!runs.length) {
    return (
      <EmptyState
        icon={History}
        title="暂无同步运行记录"
        description="执行手动扫描、增量同步或触发事件核对后，运行历史与实时进度会显示在这里。"
      />
    );
  }

  return (
    <>
      <div className="block max-w-full overflow-x-auto">
        <table className="w-full border-collapse text-left text-xs">
          <thead>
            <tr className="border-b border-line text-[11px] font-medium text-muted">
              <th className="px-4 py-2.5 whitespace-nowrap">任务</th>
              <th className="hidden px-3 py-2.5 whitespace-nowrap sm:table-cell">模式</th>
              <th className="px-3 py-2.5 whitespace-nowrap">状态</th>
              <th className="hidden px-3 py-2.5 whitespace-nowrap md:table-cell">耗时</th>
              <th className="px-4 py-2.5 text-right whitespace-nowrap">开始时间</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {runs.map((stored) => {
              const run = newerRun(stored, details[stored.id]);
              const task = tasks.find((t) => t.id === run.task_id);
              const taskName = task?.name || run.task_id;
              const openRun = () => {
                if (run.request_owned && task)
                  navigate(`tasks/${task.id}/sync`, { request_id: run.id });
                else setOpenId(run.id);
              };
              return (
                <tr
                  key={run.id}
                  onClick={openRun}
                  className="group cursor-pointer transition-colors hover:bg-subtle/60"
                >
                  <td className="px-4 py-3 align-middle">
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        openRun();
                      }}
                      className="inline-flex cursor-pointer items-center gap-1.5 text-left text-[13px] font-medium whitespace-nowrap text-ink group-hover:text-accent focus-visible:outline-2 focus-visible:outline-accent"
                    >
                      <span>{taskName}</span>
                    </button>
                    {run.error_summary && (
                      <p className="mt-0.5 max-w-md truncate text-[11px] text-danger">
                        {run.error_summary}
                      </p>
                    )}
                  </td>
                  <td className="hidden px-3 py-3 align-middle sm:table-cell">
                    <Badge tone="neutral">{modes[run.mode] || run.mode}</Badge>
                  </td>
                  <td className="px-3 py-3 align-middle">
                    <div className="flex flex-wrap items-center gap-2">
                      <Badge
                        tone={runTones[run.status as keyof typeof runTones] || "neutral"}
                        dot
                      >
                        {runStatuses[run.status] || run.status}
                      </Badge>
                      {call && act && (
                        <span onClick={(e) => e.stopPropagation()}>
                          <RunStop run={run} call={call} act={act} />
                        </span>
                      )}
                    </div>
                  </td>
                  <td className="hidden px-3 py-3 align-middle font-mono text-muted tabular-nums md:table-cell">
                    {elapsed(run)}
                  </td>
                  <td className="px-4 py-3 text-right align-middle font-mono text-muted whitespace-nowrap tabular-nums">
                    <span className="inline-flex items-center gap-1">
                      {date(run.started_at)}
                      <ChevronRight size={13} className="opacity-40 group-hover:opacity-100" />
                    </span>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      {resolvedSelected && (
        <Drawer
          title={
            <span className="inline-flex items-center gap-2">
              {tasks.find((t) => t.id === resolvedSelected.task_id)?.name || "同步运行"}
              <span className="font-mono text-xs text-muted">
                #{resolvedSelected.run_seq}
              </span>
            </span>
          }
          description={`${modes[resolvedSelected.mode] || resolvedSelected.mode} · 开始于 ${date(resolvedSelected.started_at)}`}
          size="lg"
          onClose={() => setOpenId("")}
        >
          <RunDetail
            key={resolvedSelected.id}
            run={resolvedSelected}
            call={call}
            act={act}
            pollSeconds={pollSeconds}
            onUpdate={receive}
          />
        </Drawer>
      )}
    </>
  );
}

export function RunHistory({
  call,
  act,
  tasks,
  revision,
  pollSeconds = 0,
  fixedTaskId,
}: {
  call: Call;
  act: Action;
  tasks: Task[];
  revision: number;
  pollSeconds?: number;
  fixedTaskId?: string;
}) {
  const params = parseRoute().query;
  const status = fixedTaskId ? "" : params.get("status") || "";
  const [filters, setFilters] = useState({
    task_id: fixedTaskId || params.get("task_id") || "",
    status: Object.hasOwn(runStatuses, status) ? status : "",
    mode: "",
  });
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const effectiveTask = fixedTaskId || filters.task_id;
  const query = new URLSearchParams({ limit: "21" });
  if (effectiveTask) query.set("task_id", effectiveTask);
  if (filters.status) query.set("status", filters.status);
  if (filters.mode) query.set("mode", filters.mode);
  const cursor = cursors[cursors.length - 1];
  if (cursor) query.set("before", cursor);
  const path = base + "/sync-runs?" + query;
  const { idlePaused } = useConsole();
  const firstPage = cursors.length === 1;
  const queryResult = usePollingQuery<Run[]>(call, path, runs => firstPage
    ? pollSeconds || (idlePaused && runs?.some(r => ["RUNNING", "PAUSED_COOLDOWN"].includes(r.status)) ? 10 : 0)
    : 0);
  const { error, loading, reload } = queryResult;
  useEffect(() => {
    if (revision) void reload();
  }, [revision, reload]);
  const [linkedId, setLinkedId] = useState(() => parseRoute().query.get("run_id"));
  const linked = usePollingQuery<Run>(
    call,
    linkedId ? base + "/sync-runs/" + linkedId : null,
  );
  const runs = queryResult.data || [];
  const pageRuns = runs.slice(0, 20);
  const display =
    linked.data &&
    cursors.length === 1 &&
    (!effectiveTask || linked.data.task_id === effectiveTask) &&
    !pageRuns.some((r) => r.id === linked.data?.id)
      ? [linked.data, ...pageRuns]
      : pageRuns;

  function filter(key: keyof typeof filters, value: string) {
    setFilters({ ...filters, [key]: value });
    setCursors([null]);
    setLinkedId(null);
  }

  return (
    <Card
      flush
      title="运行历史"
      description="点击任意记录在侧栏查看阶段进度、统计计数与异常明细"
      actions={
        <div className="flex flex-wrap items-center gap-2">
          {!fixedTaskId && (
            <Field>
              <Select
                aria-label="筛选任务"
                value={filters.task_id}
                onChange={(e) => filter("task_id", e.target.value)}
              >
                <option value="">全部任务</option>
                {filters.task_id && !tasks.some((t) => t.id === filters.task_id) && (
                  <option value={filters.task_id}>任务已删除</option>
                )}
                {tasks.map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name}
                  </option>
                ))}
              </Select>
            </Field>
          )}
          <Field>
            <Select
              aria-label="筛选状态"
              value={filters.status}
              onChange={(e) => filter("status", e.target.value)}
            >
              <option value="">全部状态</option>
              {Object.entries(runStatuses).map(([key, text]) => (
                <option key={key} value={key}>
                  {text}
                </option>
              ))}
            </Select>
          </Field>
          <Field>
            <Select
              aria-label="筛选模式"
              value={filters.mode}
              onChange={(e) => filter("mode", e.target.value)}
            >
              <option value="">全部模式</option>
              {Object.entries(modes).map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </Select>
          </Field>
        </div>
      }
    >
      {error && (
        <p role="alert" className="mx-4 mt-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          运行记录读取失败{runs.length > 0 ? "，显示上次数据" : ""}：{error}
        </p>
      )}
      <Runs
        runs={display}
        tasks={tasks}
        call={call}
        act={act}
        pollSeconds={firstPage && (pollSeconds || idlePaused) ? 2 : 0}
      />
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line px-4 py-3 text-xs text-muted">
        <span className="font-mono tabular-nums">
          第 {cursors.length} 页 · 每页 20 条
          {cursors.length > 1 ? "（翻页期间暂停自动刷新）" : ""}
        </span>
        <div className="flex items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            disabled={loading || cursors.length === 1}
            onClick={() => setCursors((v) => v.slice(0, -1))}
          >
            上一页
          </Button>
          <Button
            variant="secondary"
            size="sm"
            disabled={loading || !!error || runs.length <= 20}
            onClick={() => {
              setLinkedId(null);
              setCursors((v) => [...v, runs[19].id]);
            }}
          >
            下一页
          </Button>
          {cursors.length > 1 && (
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setCursors([null])}
            >
              回到最新
            </Button>
          )}
        </div>
      </div>
    </Card>
  );
}

export function RunStop({
  run,
  call,
  act,
}: {
  run: Pick<Run, "id" | "status" | "cancel_requested">;
  call: Call;
  act: Action;
}) {
  const [requested, setRequested] = useState(false);
  useEffect(() => setRequested(false), [run.id]);
  if (!["RUNNING", "PAUSED_COOLDOWN"].includes(run.status)) return null;
  return (
    <Button
      variant="danger"
      size="sm"
      type="button"
      disabled={requested || run.cancel_requested}
      onClick={async () => {
        if (
          !(await confirmAction(
            "停止本次同步？已完成的文件操作会保留，当前文件处理完成后停止。",
          ))
        )
          return;
        setRequested(true);
        void act(async () => {
          try {
            await call(base + "/sync-runs/" + run.id + "/cancel", "POST");
          } catch (e) {
            setRequested(false);
            throw e;
          }
        }, "停止请求已受理，等待当前操作完成");
      }}
    >
      <Square size={11} />
      {requested || run.cancel_requested ? "正在停止…" : "停止"}
    </Button>
  );
}

const stages: Record<string, string> = {
  LISTING: "扫描网盘目录",
  RECONCILING: "核对文件与恢复未完成操作",
  MATERIALIZING: "写入与移动文件",
  DELETING: "核对缺失与处理删除",
  FINALIZING: "保存结果",
  PAUSED: "等待冷却结束",
  FINISHED: "运行结束",
};

const activities: Record<string, string> = {
  LISTING: "列举目录",
  QUOTA: "等待配额（正在为播放让步）",
  REFRESHING_CREDENTIALS: "刷新网盘授权",
  RETRY_BACKOFF: "等待重试",
  FILE: "处理文件",
  DOWNLOAD: "下载元数据",
  DELETE: "删除已登记文件",
};

const issues: Record<string, [string, string]> = {
  REPAIR_STALE: ["文件记录已变化", "刷新文件列表后重新选择；已完成的操作不会再次套用旧版本。"],
  REPAIR_REMOTE_MISSING: ["原目录未找到该文件", "文件可能已移动或离开任务范围，请手动扫描所在目录核对。"],
  REPAIR_REMOTE_CHANGED: ["远端内容或位置已改变", "补建仅针对原位置的缺失 STRM；刷新后选中重试或手动扫描。"],
  REPAIR_LOCAL_OCCUPIED: ["本地内容无法确认归属", "现有内容已保留。核对并自行移开占位文件后重试。"],
  REPAIR_NOT_MISSING: ["STRM 已存在", "文件正常保留，无需补建。"],
  LISTING_FAILED: ["目录列举失败", "检查账号、网络和限流状态；该轮不会进入删除阶段。"],
  DEPTH_LIMIT: ["超过目录深度限制", "检查远端目录层级和 max_depth；该轮不会进入删除阶段。"],
  FILE_OPERATION_FAILED: ["文件操作失败", "检查挂载、权限和空间后重新同步。"],
  FILE_CATEGORY_CHANGED: ["同一远端文件的分类已改变", "已保留原登记和本地内容；核对远端身份及分类，不会自动转换或覆盖原文件。"],
  DOWNLOAD_FAILED: ["元数据下载未完成", "检查网络、账号配额和文件大小限制，在事件队列重试或手动扫描。"],
  CREATE_CONFLICT: ["创建冲突", "查看任务冲突列表，确认目标是否被其他文件占用。"],
  MOVE_CONFLICT: ["移动冲突", "旧文件已保留，检查目标占位文件。"],
  UNSUPPORTED_RENAME: ["文件系统不支持安全移动", "检查文件系统是否支持原子非覆盖移动。"],
  MISSING_PLAY_KEY: ["缺少播放键", "确认网盘文件可播放，再重新同步。"],
};

function newerRun(stored: Run, detail?: Run): Run {
  if (!detail) return stored;
  const terminal = (value: Run) =>
    !["RUNNING", "PAUSED_COOLDOWN"].includes(value.status);
  if (terminal(stored) !== terminal(detail))
    return terminal(stored) ? stored : detail;
  const stamp = (value: Run) =>
    Date.parse(
      value.progress?.updated_at || value.finished_at || value.started_at,
    );
  return stamp(detail) >= stamp(stored) ? detail : stored;
}

export function RunDetail({
  run,
  call,
  act,
  pollSeconds,
  onUpdate,
}: {
  run: Run;
  call?: Call;
  act?: Action;
  pollSeconds: number;
  onUpdate: (run: Run) => void;
}) {
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    if (!call) return;
    let timer: number | undefined;
    let active = true,
      pending = false,
      terminal = false;
    const read = async () => {
      if (pending || terminal || document.visibilityState !== "visible") return;
      pending = true;
      try {
        const value = await call<Run>(base + "/sync-runs/" + run.id);
        if (active) {
          onUpdate(value);
          setError("");
        }
        terminal = !["RUNNING", "PAUSED_COOLDOWN"].includes(value.status);
        if (terminal) window.clearInterval(timer);
      } catch (e) {
        if (active) setError(formatError(e));
      } finally {
        pending = false;
      }
    };
    const schedule = () => {
      window.clearInterval(timer);
      if (terminal || document.visibilityState !== "visible") return;
      void read();
      if (pollSeconds) timer = window.setInterval(read, pollSeconds * 1000);
    };
    schedule();
    if (pollSeconds) document.addEventListener("visibilitychange", schedule);
    return () => {
      active = false;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", schedule);
    };
  }, [call, run.id, pollSeconds, refresh, onUpdate]);

  const current = run;
  const p = current.progress;
  const running = current.status === "RUNNING";
  const stale =
    running && p?.updated_at && Date.now() - Date.parse(p.updated_at) > 15000;
  const hasCount = (key: keyof typeof counters) => {
    const value = current.stats?.[key];
    return typeof value === "number" && value > 0;
  };
  const conflicts = hasCount("conflicts_create") || hasCount("conflicts_move") ||
    p?.issues.some(issue => issue.code === "CREATE_CONFLICT" || issue.code === "MOVE_CONFLICT");
  const approvals = current.status === "DELETE_FROZEN" || hasCount("frozen");
  const aborted = current.status === "ABORTED_ERROR";
  const total = (...keys: string[]) => keys.reduce((sum, key) => {
    const value = current.stats?.[key];
    return sum + (typeof value === "number" ? value : 0);
  }, 0);
  const stats = Object.entries(counters).filter(
    ([key]) => typeof current.stats?.[key] === "number",
  );

  return (
    <div aria-label="同步运行详情" className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Badge
            tone={runTones[current.status as keyof typeof runTones] || "neutral"}
            dot
          >
            {runStatuses[current.status] || current.status}
          </Badge>
          {pollSeconds > 0 &&
            ["RUNNING", "PAUSED_COOLDOWN"].includes(current.status) && (
              <span className="text-[11px] text-muted">每 {pollSeconds}s 自动刷新</span>
            )}
        </div>
        <div className="flex items-center gap-2">
          {call && act && <RunStop run={current} call={call} act={act} />}
          {call && (
            <Button
              variant="secondary"
              size="sm"
              onClick={() => setRefresh((v) => v + 1)}
            >
              <RefreshCw size={12} />
              刷新详情
            </Button>
          )}
        </div>
      </div>

      {error && (
        <p role="alert" className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          详情更新失败，保留上次数据：{error}
        </p>
      )}

      {current.error_summary && (
        <p className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere">
          {current.error_summary}
        </p>
      )}

      {(conflicts || approvals || aborted) && (
        <div className="flex flex-wrap gap-2">
          {conflicts && <ButtonLink size="sm" variant="secondary" href={href("activity/files", {
            task_id: current.task_id, status: "CONFLICT_CREATE,CONFLICT_MOVE",
          })}>查看任务冲突</ButtonLink>}
          {approvals && <ButtonLink size="sm" variant="secondary" href={href("activity/approvals", {
            task_id: current.task_id,
          })}>查看待审批文件</ButtonLink>}
          {aborted && <ButtonLink size="sm" variant="secondary" href={href("activity/logs", {
            kind: "service", level: "WARN",
          })}>全局服务告警</ButtonLink>}
        </div>
      )}

      {current.finished_at && stats.length > 0 && <section aria-label="同步结果汇总" className="space-y-2">
        <dl className="grid grid-cols-2 gap-2 sm:grid-cols-4">
          {[
            ["已生成", total("created")],
            ["跳过", total("samples_skipped","skipped_no_play_key","unknown_parent_skipped","cross_root_skipped","repair_skipped")],
            ["冲突", total("conflicts_create","conflicts_move")],
            ["失败", total("download_failures","fs_errors","unsupported_renames") + Math.max(current.failed_dirs ?? 0,total("failed_dirs"))],
          ].map(([label,count]) => <div key={label} className="rounded-lg bg-subtle px-3 py-2">
            <dt className="text-xs text-muted">{label}</dt>
            <dd className="mt-1 text-lg font-semibold tabular-nums">{count}</dd>
          </div>)}
        </dl>
        <p className="text-xs text-secondary">已生成含新建的 STRM 和附属文件，另接管 {total("adopted")} 项。失败按目录、下载和文件操作计次。</p>
        <a className="text-xs text-accent underline" href={"#/activity/files?task_id="+encodeURIComponent(current.task_id)}>查看该目录的文件样本</a>
      </section>}

      {current.mode === "FULL" && (
        <div className="rounded-lg border border-line bg-subtle/40 px-3.5 py-2.5 text-xs">
          <span className="text-muted">扫描范围：</span>
          <code className="font-mono text-ink wrap-anywhere">
            {current.scope_path == null
              ? "未记录扫描范围"
              : current.scope_path || "/（任务根目录）"}
          </code>
          {current.status === "PAUSED_COOLDOWN" && (
            <span className="ml-2 text-warn">· {current.request_owned ? "原请求将在冷却后自动继续" : "旧运行需先取消，再提交新的目录扫描"}</span>
          )}
        </div>
      )}

      <DataList
        items={[
          ["耗时", elapsed(current)],
          ["结束时间", date(current.finished_at)],
          [
            "失败目录",
            Math.max(
              current.failed_dirs ?? 0,
              typeof current.stats.failed_dirs === "number"
                ? current.stats.failed_dirs
                : 0,
            ),
          ],
          ...(p
            ? [
                [
                  "当前阶段",
                  current.status === "PAUSED_COOLDOWN"
                    ? current.mode === "FULL"
                      ? (current.request_owned ? "等待原请求继续" : "等待处理旧运行")
                      : "等待冷却恢复"
                    : !running
                      ? "运行结束"
                      : stages[p.stage] || p.stage,
                ] as [string, string],
              ]
            : []),
        ]}
      />

      {p && p.total_files !== null && (
        <div className="space-y-1.5">
          <div className="flex items-center justify-between text-xs text-muted">
            <span>文件处理进度</span>
            <span className="font-mono tabular-nums text-ink">
              {p.processed_files} / {p.total_files}
            </span>
          </div>
          <Progress max={Math.max(1, p.total_files)} value={p.processed_files} />
        </div>
      )}

      {stale && (
        <p role="status" className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          进度超过 15 秒未更新，请检查服务是否重启或数据库是否可用。
        </p>
      )}

      {p && running && !current.cancel_requested && p.activities.length > 0 && (
        <div className="space-y-1.5 rounded-lg border border-line bg-subtle/40 p-3">
          <p className="text-[11px] font-medium text-muted">当前活动</p>
          <ul className="space-y-1 text-xs">
            {p.activities.map((a, i) => (
              <li key={i} className="wrap-anywhere text-ink">
                <span className="font-medium">{activities[a.kind] || a.kind}</span>
                {a.path && (
                  <code className="ml-1.5 font-mono text-[11px] text-muted">
                    {a.path}
                  </code>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}

      {p && (p.issues.length > 0 || p.dropped_issues > 0) && (
        <div className="space-y-2.5 border-t border-line pt-4">
          <div className="flex items-center justify-between">
            <h3 className="text-xs font-semibold text-muted">失败与冲突明细</h3>
            {p.dropped_issues > 0 && (
              <span className="text-[11px] text-muted">
                展示最近 100 项（另省略 {p.dropped_issues} 项）
              </span>
            )}
          </div>
          {!p.issues.length ? (
            <p className="text-xs text-muted">明细已省略。</p>
          ) : (
            <ul className="divide-y divide-line rounded-lg border border-line bg-subtle/20">
              {p.issues.map((issue, i) => (
                <li className="space-y-1 px-3 py-2.5 text-xs" key={i}>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-medium text-danger">
                      {issues[issue.code]?.[0] || issue.code}
                    </span>
                    <span className="font-mono text-[11px] text-muted">
                      {date(issue.at)}
                    </span>
                  </div>
                  {issue.path && (
                    <code className="block font-mono text-[11px] text-ink wrap-anywhere">
                      {issue.path}
                    </code>
                  )}
                  {issue.file_id && !["LISTING_FAILED","DEPTH_LIMIT"].includes(issue.code) &&
                    <FileButton target={{taskId:current.task_id, remoteId:issue.file_id}} />}
                  {issues[issue.code]?.[1] && (
                    <p className="text-[11px] text-muted">{issues[issue.code][1]}</p>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {stats.length > 0 && (
        <details className="space-y-2 border-t border-line pt-3">
          <summary className="cursor-pointer py-1 text-sm font-medium">执行统计</summary>
          <DataList items={stats.map(([key, label]) => [label, current.stats[key]])} />
        </details>
      )}
    </div>
  );
}
