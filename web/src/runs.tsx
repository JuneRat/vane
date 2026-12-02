import { Fragment, useState } from "react";
import { date, type Run, type Task } from "./api";

const counters = {
  dirs: "扫描目录",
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

export function Runs({ runs, tasks }: { runs: Run[]; tasks: Task[] }) {
  const [open, setOpen] = useState("");
  return (
    <div className="table">
      <table>
        <thead>
          <tr>
            <th>任务 / 运行</th>
            <th>模式</th>
            <th>状态</th>
            <th>开始时间</th>
          </tr>
        </thead>
        <tbody>
          {runs.map((run) => {
            const expanded = open === run.id;
            const stats = Object.entries(counters).filter(
              ([key]) => typeof run.stats?.[key] === "number",
            );
            return (
              <Fragment key={run.id}>
                <tr>
                  <td>
                    <button
                      className="run-toggle"
                      aria-expanded={expanded}
                      onClick={() => setOpen(expanded ? "" : run.id)}
                    >
                      <span aria-hidden="true">{expanded ? "▾" : "▸"}</span>{" "}
                      {tasks.find((t) => t.id === run.task_id)?.name ||
                        run.task_id}{" "}
                      · #{run.run_seq}
                    </button>
                  </td>
                  <td>
                    <code>{run.mode}</code>
                  </td>
                  <td>
                    <span
                      className={
                        "status " + (run.status === "COMPLETED" ? "good" : "")
                      }
                    >
                      {run.status}
                    </span>
                    {run.error_summary && <small>{run.error_summary}</small>}
                  </td>
                  <td>{date(run.started_at)}</td>
                </tr>
                {expanded && (
                  <tr>
                    <td colSpan={4} className="run-detail">
                      <dl>
                        <div>
                          <dt>结束时间</dt>
                          <dd>{date(run.finished_at)}</dd>
                        </div>
                        <div>
                          <dt>耗时</dt>
                          <dd>{elapsed(run)}</dd>
                        </div>
                        <div>
                          <dt>失败目录</dt>
                          <dd>{run.failed_dirs}</dd>
                        </div>
                      </dl>
                      {stats.length ? (
                        <dl>
                          {stats.map(([key, label]) => (
                            <div key={key}>
                              <dt>{label}</dt>
                              <dd>{run.stats[key]}</dd>
                            </div>
                          ))}
                        </dl>
                      ) : (
                        <small>暂无已记录的文件统计。</small>
                      )}
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
      {!runs.length && <p className="empty">还没有同步运行记录。</p>}
    </div>
  );
}
