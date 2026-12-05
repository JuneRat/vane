import { DataList } from "../ui/DataList";
import { Button } from "../ui/Button";
import { Select, FieldGrid, Field } from "../ui/FormControls";
import { Badge } from "../ui/Badge";
import { confirmAction } from "../ui/ConfirmDialog";
import { modes, runTones } from "../../lib/labels";
import { parseRoute } from "../../lib/router";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Fragment, useCallback, useEffect, useState } from "react";
import {
  base,
  date,
  type Call,
  type Action,
  type Run,
  type Task,
} from "../../api/index";

export const runStatuses: Record<string, string> = {
  RUNNING: "运行中",
  PAUSED_COOLDOWN: "冷却后续扫",
  COMPLETED: "已完成",
  CANCELLED: "已停止",
  ABORTED_ERROR: "异常中止",
  DELETE_FROZEN: "删除待审批",
};

const counters = {
  repair_skipped: "修复跳过（见具体原因）",
  dirs: "扫描目录",
  directory_requests: "目录请求（含重试）",
  event_hints: "批次事件数",
  event_merged: "合并省去的重复核对",
  pages: "列举页数",
  remote_files: "纳入扫描的文件",
  created: "新增",
  adopted: "接管已有文件",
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
  intents_converged: "已恢复的文件操作",
  unfrozen: "解除冻结",
  conflict_create_expired: "已失效的创建冲突",
  missing_advanced: "缺失计数推进",
  empty_dirs_removed: "清理空目录",
  temp_files_swept: "清理临时文件",
  degraded_to_full: "回退全量",
  backfilled_dirs: "补录目录",
  truncated_dirs: "达到上限的目录",
};

function elapsed(run: Run) {
  if (!run.finished_at) return run.status === "RUNNING" ? "运行中" : "—";
  const ms = Date.parse(run.finished_at) - Date.parse(run.started_at);
  if (!Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) return "< 1 秒";
  const seconds = Math.floor(ms / 1000);
  const hours = Math.floor(seconds / 3600),
    minutes = Math.floor(seconds / 60) % 60;
  return [
    hours && hours + " 小时",
    (hours || minutes) && minutes + " 分",
    (seconds % 60) + " 秒",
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
  const [open, setOpen] = useState(parseRoute().query.get("run_id") || "");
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
  return (
    <div className="block max-w-full overflow-x-auto">
      <table className="w-full border-collapse text-left text-xs">
        <thead>
          <tr>
            <th className="border-b border-line p-2.5 text-[11px] font-medium whitespace-nowrap text-muted">
              任务 / 运行
            </th>
            <th className="border-b border-line p-2.5 text-[11px] font-medium whitespace-nowrap text-muted">
              模式
            </th>
            <th className="border-b border-line p-2.5 text-[11px] font-medium whitespace-nowrap text-muted">
              状态
            </th>
            <th className="border-b border-line p-2.5 text-[11px] font-medium whitespace-nowrap text-muted">
              开始时间
            </th>
          </tr>
        </thead>
        <tbody>
          {runs.map((stored) => {
            const run = newerRun(stored, details[stored.id]);
            const expanded = open === run.id;
            return (
              <Fragment key={run.id}>
                <tr>
                  <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                    <button
                      className="inline-flex max-w-full cursor-pointer items-center justify-start gap-2 bg-transparent p-0 text-left font-semibold whitespace-normal text-ink focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent"
                      aria-expanded={expanded}
                      onClick={() => setOpen(expanded ? "" : run.id)}
                    >
                      <span aria-hidden="true">{expanded ? "▾" : "▸"}</span>{" "}
                      {tasks.find((t) => t.id === run.task_id)?.name ||
                        run.task_id}{" "}
                      · #{run.run_seq}
                    </button>
                  </td>
                  <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                    <Badge tone="neutral">{modes[run.mode] || run.mode}</Badge>
                  </td>
                  <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                    <Badge
                      tone={runTones[run.status as keyof typeof runTones] || "neutral"}
                    >
                      {runStatuses[run.status] || run.status}
                    </Badge>
                    {run.error_summary && (
                      <small className="block font-normal wrap-anywhere text-xs text-muted">
                        {run.error_summary}
                      </small>
                    )}
                    {call && act && <RunStop run={run} call={call} act={act} />}
                  </td>
                  <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                    {date(run.started_at)}
                  </td>
                </tr>
                {expanded && (
                  <tr>
                    <td colSpan={4} className="bg-canvas p-3.5 md:p-5">
                      <RunDetail
                        key={run.id}
                        run={run}
                        call={call}
                        pollSeconds={pollSeconds}
                        onUpdate={receive}
                      />
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
      {!runs.length && (
        <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
          还没有同步运行记录。
        </p>
      )}
    </div>
  );
}

export function RunHistory({
  call,
  act,
  tasks,
  revision,
  pollSeconds = 0,
}: {
  call: Call;
  act: Action;
  tasks: Task[];
  revision: number;
  pollSeconds?: number;
}) {
  const [filters, setFilters] = useState({
    task_id: parseRoute().query.get("task_id") || "",
    status: "",
    mode: "",
  });
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const query = new URLSearchParams({ limit: "21" });
  for (const [key, value] of Object.entries(filters))
    if (value) query.set(key, value);
  const cursor = cursors[cursors.length - 1];
  if (cursor) query.set("before", cursor);
  const path = base + "/sync-runs?" + query;
  const activePoll = cursors.length === 1 ? pollSeconds : 0;
  const queryResult = usePollingQuery<Run[]>(call, path, activePoll);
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
    linked.data && cursors.length === 1 &&
    (!filters.task_id || linked.data.task_id === filters.task_id) &&
    !pageRuns.some((r) => r.id === linked.data?.id)
      ? [linked.data, ...pageRuns]
      : pageRuns;
  function filter(key: keyof typeof filters, value: string) {
    setFilters({ ...filters, [key]: value });
    setCursors([null]);
    setLinkedId(null);
  }
  return (
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-label="运行历史"
    >
      <FieldGrid>
        <Field>
          筛选任务
          <Select
            value={filters.task_id}
            onChange={(e) => filter("task_id", e.target.value)}
          >
            <option value="">全部任务</option>
            {filters.task_id &&
              !tasks.some((t) => t.id === filters.task_id) && (
                <option value={filters.task_id}>任务已删除</option>
              )}
            {tasks.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}
              </option>
            ))}
          </Select>
        </Field>
        <Field>
          筛选状态
          <Select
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
          筛选模式
          <Select
            value={filters.mode}
            onChange={(e) => filter("mode", e.target.value)}
          >
            <option value="">全部模式</option>
            <option value="FULL">手动目录扫描</option>
            <option value="EVENT">事件核对</option>
            <option value="INCREMENTAL">增量</option>
            <option value="PATH_TRIGGER">定点入库</option>
            <option value="FILE_REPAIR">文件修复</option>
          </Select>
        </Field>
      </FieldGrid>
      {error && (
        <p
          role="alert"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          运行记录读取失败{runs.length > 0 ? "，显示上次数据" : ""}：{error}
        </p>
      )}
      {loading && (
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          正在更新运行记录…
        </small>
      )}
      <Runs
        runs={display}
        tasks={tasks}
        call={call}
        act={act}
        pollSeconds={activePoll ? 2 : 0}
      />
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        <Button
          variant="secondary"
          disabled={loading || cursors.length === 1}
          onClick={() => setCursors((v) => v.slice(0, -1))}
        >
          上一页
        </Button>
        <span className="text-xs">第 {cursors.length} 页 · 每页 20 条</span>
        <Button
          variant="secondary"
          disabled={loading || !!error || runs.length <= 20}
          onClick={() => {
            setLinkedId(null);
            setCursors((v) => [...v, runs[19].id]);
          }}
        >
          下一页
        </Button>
        <Button
          variant="secondary"
          disabled={cursors.length === 1}
          onClick={() => setCursors([null])}
        >
          回到最新
        </Button>
      </div>
      {cursors.length > 1 && <p className="text-xs text-muted">查看历史页期间暂停自动刷新，可手动刷新或回到最新。</p>}
    </section>
  );
}

export function RunStop({
  run,
  call,
  act,
}: {
  run: Run;
  call: Call;
  act: Action;
}) {
  const [requested, setRequested] = useState(false);
  useEffect(() => setRequested(false), [run.id]);
  if (!["RUNNING", "PAUSED_COOLDOWN"].includes(run.status)) return null;
  return (
    <Button
      variant="danger"
      type="button"
      disabled={requested || run.cancel_requested}
      onClick={async () => {
        if (
          !(await confirmAction(
            "停止本次同步？已完成的文件操作会保留，当前文件处理完成后停止；后续定时计划仍会运行。",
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
      {requested || run.cancel_requested
        ? "正在停止…"
        : "停止同步 #" + run.run_seq}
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
  QUOTA: "等待配额（可能正在为播放让步）",
  REFRESHING_CREDENTIALS: "刷新网盘授权",
  RETRY_BACKOFF: "等待重试",
  FILE: "处理文件",
  DOWNLOAD: "下载元数据",
  DELETE: "删除已登记文件",
};
const issues: Record<string, [string, string]> = {
  REPAIR_STALE: [
    "文件记录已变化",
    "刷新文件列表后重新选择；已完成的操作不会再次套用旧版本。",
  ],
  REPAIR_REMOTE_MISSING: [
    "原目录未找到该文件",
    "文件可能已移动或离开任务范围，请手动扫描所在目录核对。",
  ],
  REPAIR_REMOTE_CHANGED: [
    "远端内容或位置已改变",
    "补建仅针对原位置的缺失 STRM；刷新后选中重试或手动扫描所在目录。",
  ],
  REPAIR_LOCAL_OCCUPIED: [
    "本地内容无法确认归属",
    "现有内容已保留。核对并自行移开占位文件后重试。",
  ],
  REPAIR_NOT_MISSING: ["STRM 已存在", "文件正常保留，无需补建。"],
  LISTING_FAILED: [
    "目录列举失败",
    "检查账号、网络和限流状态；该轮不会进入删除阶段。",
  ],
  DEPTH_LIMIT: [
    "超过目录深度限制",
    "检查远端目录层级和 max_depth；该轮不会进入删除阶段。",
  ],
  FILE_OPERATION_FAILED: ["文件操作失败", "检查挂载、权限和空间后重新同步。"],
  DOWNLOAD_FAILED: [
    "元数据下载未完成",
    "检查网络、账号配额和文件大小限制，在事件队列重试或手动扫描所在目录。",
  ],
  CREATE_CONFLICT: [
    "创建冲突",
    "查看任务冲突列表，确认目标是否被其他文件占用。",
  ],
  MOVE_CONFLICT: ["移动冲突", "旧文件已保留，检查目标占位文件。"],
  UNSUPPORTED_RENAME: [
    "文件系统不支持安全移动",
    "检查文件系统是否支持原子非覆盖移动。",
  ],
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
function RunDetail({
  run,
  call,
  pollSeconds,
  onUpdate,
}: {
  run: Run;
  call?: Call;
  pollSeconds: number;
  onUpdate: (run: Run) => void;
}) {
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    if (!call) return;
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
      } catch (e) {
        if (active) setError(String(e));
      } finally {
        pending = false;
      }
    };
    void read();
    const timer = pollSeconds
      ? setInterval(() => {
          void read();
        }, pollSeconds * 1000)
      : undefined;
    if (pollSeconds) document.addEventListener("visibilitychange", read);
    return () => {
      active = false;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", read);
    };
  }, [call, run.id, pollSeconds, refresh, onUpdate]);
  const current = run;
  const p = current.progress;
  const running = current.status === "RUNNING";
  const stale =
    running && p?.updated_at && Date.now() - Date.parse(p.updated_at) > 15000;
  const stats = Object.entries(counters).filter(
    ([key]) => typeof current.stats?.[key] === "number",
  );
  return (
    <div aria-label="同步运行详情">
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        <strong>{runStatuses[current.status] || current.status}</strong>
        {call && (
          <Button variant="secondary" onClick={() => setRefresh((v) => v + 1)}>
            刷新详情
          </Button>
        )}
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          {pollSeconds &&
          ["RUNNING", "PAUSED_COOLDOWN"].includes(current.status)
            ? `每 ${pollSeconds} 秒更新，离开页面时暂停`
            : "显示已保存的运行信息"}
        </small>
      </div>
      {error && (
        <p
          role="alert"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          详情更新失败，保留上次数据：{error}
        </p>
      )}
      {current.mode === "FULL" && (
        <p className="my-2.5 wrap-anywhere text-muted">
          手动扫描目录：
          <code className="font-mono text-xs whitespace-normal wrap-anywhere">
            {current.scope_path == null
              ? "旧运行未指定范围，请停止后重新选择目录"
              : current.scope_path || "/（任务根目录）"}
          </code>
          {current.status === "PAUSED_COOLDOWN" &&
            " · 需要手动指定同一目录继续"}
        </p>
      )}
      <DataList
        items={[
          ["结束时间", date(current.finished_at)],
          ["耗时", elapsed(current)],
          [
            "失败目录",
            Math.max(
              current.failed_dirs,
              typeof current.stats.failed_dirs === "number"
                ? current.stats.failed_dirs
                : 0,
            ),
          ],
        ]}
      />
      {p ? (
        <>
          <DataList
            items={[
              [
                "当前阶段",
                current.status === "PAUSED_COOLDOWN"
                  ? current.mode === "FULL"
                    ? "等待手动继续"
                    : "等待冷却或调度恢复"
                  : !running
                    ? "运行结束"
                    : stages[p.stage] || p.stage,
              ],
              ["进度采样时间", date(p.updated_at)],
              ...(p.total_files !== null
                ? [
                    ["文件处理", `${p.processed_files} / ${p.total_files}`] as [
                      string,
                      string,
                    ],
                  ]
                : []),
            ]}
          />
          {stale && (
            <p
              className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
              role="status"
            >
              进度超过 15 秒未更新，请检查服务是否重启或数据库是否可用。
            </p>
          )}
          {running && !current.cancel_requested && p.activities.length > 0 && (
            <ul className="list-none p-0">
              {p.activities.map((a, i) => (
                <li key={i}>
                  {activities[a.kind] || a.kind}
                  {a.path && (
                    <>
                      {" "}
                      ·{" "}
                      <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                        {a.path}
                      </code>
                    </>
                  )}
                  {a.file_id && (
                    <small className="block font-normal wrap-anywhere text-xs text-muted">
                      文件 / 目录 ID：{a.file_id}
                    </small>
                  )}
                </li>
              ))}
            </ul>
          )}
          {current.cancel_requested && running && (
            <p className="my-2.5 wrap-anywhere text-muted">
              已请求停止，正在等待当前安全操作完成。
            </p>
          )}
          {running && p.stage === "LISTING" && (
            <small className="block font-normal wrap-anywhere text-xs text-muted">
              扫描总量尚未确定，下面显示已处理计数。
            </small>
          )}
        </>
      ) : (
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          此记录尚无阶段采样；旧版历史记录保留原有统计。
        </small>
      )}
      {stats.length ? (
        <DataList
          items={stats.map(([key, label]) => [label, current.stats[key]])}
        />
      ) : (
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          暂无已记录的文件统计。
        </small>
      )}
      {p && (
        <div>
          <h3 className="my-3 text-[15px] font-semibold">失败与冲突明细</h3>
          {p.dropped_issues > 0 && (
            <p className="my-2.5 wrap-anywhere text-muted">
              保留最近 100 项，另有 {p.dropped_issues}{" "}
              项未在此列出；统计计数包含全部结果。
            </p>
          )}
          {!p.issues.length ? (
            <p className="my-2.5 wrap-anywhere text-muted">
              尚无已记录的失败或冲突。
            </p>
          ) : (
            <ul className="list-none p-0">
              {p.issues.map((issue, i) => (
                <li className="border-t border-line py-3" key={i}>
                  <strong>{issues[issue.code]?.[0] || issue.code}</strong> ·{" "}
                  {date(issue.at)}
                  {issue.path && (
                    <code className="block font-mono text-xs whitespace-normal wrap-anywhere">
                      {issue.path}
                    </code>
                  )}
                  {issue.file_id && (
                    <small className="block font-normal wrap-anywhere text-xs text-muted">
                      文件 / 目录 ID：{issue.file_id}
                    </small>
                  )}
                  <small className="block font-normal wrap-anywhere text-xs text-muted">
                    {issues[issue.code]?.[1]}
                  </small>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
