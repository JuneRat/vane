import { DataList } from "../ui/DataList";
import { Input, Field } from "../ui/FormControls";
import { Button } from "../ui/Button";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { useEffect, useState } from "react";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useConsole } from "../../lib/console";
import { QrAuthFlow } from "./QrAuthFlow";
import { DirectoryBrowser } from "./DirectoryBrowser";
import { confirmAction } from "../ui/ConfirmDialog";
import { navigate, href } from "../../lib/router";
import {
  base,
  date,
  type Account,
  type Action,
  type Call,
  type Task,
  type EventMetrics,
  type EventQueue,
} from "../../api/index";

function EventTelemetry({ metrics }: { metrics?: EventMetrics }) {
  const [, tick] = useState(0);
  useEffect(() => {
    if (!metrics?.oldest_pending_at) return;
    const timer = setInterval(() => tick((n) => n + 1), 15000);
    return () => clearInterval(timer);
  }, [metrics?.oldest_pending_at]);
  if (!metrics) return null;
  const seconds = metrics.oldest_pending_at
    ? Math.max(
        0,
        Math.floor((Date.now() - Date.parse(metrics.oldest_pending_at)) / 1000),
      )
    : null;
  const age =
    seconds === null
      ? "无积压"
      : seconds < 60
        ? `${seconds} 秒`
        : seconds < 3600
          ? `${Math.floor(seconds / 60)} 分钟`
          : `${Math.floor(seconds / 3600)} 小时 ${Math.floor((seconds % 3600) / 60)} 分钟`;
  return (
    <section aria-label="事件请求统计">
      <DataList
        items={[
          ["待处理事件", metrics.pending],
          ["最长等待", age],
          ["已记录目录请求", metrics.directory_requests],
          ["合并省去的重复核对", metrics.merged_reconciliations],
          ["处理批次", metrics.batches],
        ]}
      />
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        累计统计独立持久化，清理旧运行记录后保留。目录请求含重试，不含事件采集、位置查询和下载；合并数按省去的核对次数计。
      </small>
      <p className="my-2.5 wrap-anywhere text-muted">
        同目录静默 {metrics.quiet_seconds} 秒后聚合处理，最长聚合等待{" "}
        {metrics.max_wait_seconds} 秒，每批最多 {metrics.batch_max_hints}{" "}
        条。到期后仍需等待调度、队列和配额。
      </p>
    </section>
  );
}

const issues: Record<string, string> = {
  AUTH_REQUIRED: "事件授权失效，请重新扫码",
  RATE_LIMITED: "事件接口限流，冷却后重试",
  UPSTREAM_UNAVAILABLE: "事件接口暂时不可用，稍后重试",
  COVERAGE_LIMIT: "事件历史超过单轮上限，请手动扫描需要核对的目录",
  MANUAL_REVIEW: "远端位置或删除状态需要手动核对",
  WORK_LIMIT: "目录变化超过自动处理上限，请手动扫描该目录",
  RECONCILE_FAILED: "目录核对未完成，请查看运行记录",
};
export function EventAuthorization({
  account,
  call,
  act,
}: {
  account: Account;
  call: Call;
  act: Action;
}) {
  const status = account.events;
  const endpoint = base + "/accounts/" + account.id + "/events";
  return (
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-label="事件同步授权"
    >
      <h3 className="my-3 text-[15px] font-semibold">事件同步</h3>
      <p className="my-2.5 wrap-anywhere text-muted">
        {status?.configured
          ? status.enabled
            ? "已启用"
            : "已暂停"
          : "尚未授权"}{" "}
        · 待处理 {status?.pending ?? 0} · 待核对 {status?.needs_review ?? 0}
      </p>
      <EventTelemetry metrics={status?.metrics} />
      {status?.coverage_gap && (
        <p className="my-2.5 wrap-anywhere text-muted" role="status">
          离线时间超过事件观察窗口，可能遗漏变化。请手动选择相关目录核对，再确认此提示。
        </p>
      )}
      <p className="my-2.5 wrap-anywhere text-muted">
        最近完整采集：{date(status?.last_success_at ?? null)}
      </p>
      {status?.issue_code && (
        <p className="my-2.5 wrap-anywhere text-muted" role="status">
          {issues[status.issue_code] ?? status.issue_code}
        </p>
      )}
      <p className="my-2.5 wrap-anywhere text-muted">
        使用当前账号扫码建立事件登录，每分钟读取变化。首次入库和完整核对请在任务中手动选择目录扫描。
      </p>
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        {status?.configured && (
          <Button
            variant="secondary"
            type="button"
            onClick={() =>
              void act(
                () => call(endpoint, "PATCH", { enabled: !status.enabled }),
                status.enabled ? "事件同步已暂停" : "事件同步已启用",
              )
            }
          >
            {status.enabled ? "暂停事件同步" : "启用事件同步"}
          </Button>
        )}
      </div>
      {status?.coverage_gap && (
        <Button
          variant="secondary"
          type="button"
          onClick={() =>
            void act(
              () =>
                call(endpoint, "PATCH", {
                  enabled: status.enabled,
                  acknowledge_gap: true,
                }),
              "已确认覆盖提示",
            )
          }
        >
          已手动核对，确认覆盖提示
        </Button>
      )}
      {account.status === "ACTIVE" && (
        <QrAuthFlow kind="events" account={account} call={call} act={act} />
      )}
    </section>
  );
}

export function TaskEventScan({ task, call, act, revision }: { task: Task; call: Call; act: Action; revision?: number }) {
  const [directory, setDirectory] = useState("");
  return <>
    <ScopedScan task={task} call={call} act={act} directory={directory} setDirectory={setDirectory} />
    <EventJobs task={task} call={call} act={act} revision={revision} onDirectory={(value) => {
      setDirectory(value);
      const input = document.getElementById(`scoped-directory-${task.id}`);
      input?.scrollIntoView({ behavior: "smooth", block: "center" });
      input?.focus();
    }} />
  </>;
}

function ScopedScan({
  task,
  call,
  act: after,
  directory,
  setDirectory,
}: {
  task: Task;
  call: Call;
  act: Action;
  directory: string;
  setDirectory: (value: string) => void;
}) {
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const [open, setOpen] = useState(false);
  return (
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-label="手动目录扫描"
    >
      <h3 className="my-3 text-[15px] font-semibold">手动扫描目录</h3>
      <p className="my-2.5 wrap-anywhere text-muted">
        核对选中目录及子目录，按删除宽限与预算检查托管文件。
      </p>
      <form
        className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
        onSubmit={async (e) => {
          e.preventDefault();
          if (
            busy ||
            !directory ||
            (!task.enabled &&
              !(await confirmAction(
                "任务已停用，仍要手动扫描一次？定时调度保持停用。",
              )))
          )
            return;
          void act(async () => {
            const r = await call<{ run_id: string }>(
              `${base}/sync-tasks/${task.id}/run`,
              "POST",
              {
                mode: "FULL",
                directory,
                ...(!task.enabled ? { force: true } : {}),
              },
            );
            navigate("runs", { task_id: task.id, run_id: r.run_id });
          }, "指定目录扫描已受理");
        }}
      >
        <Field>
          扫描目录（相对任务根）
          <Input
            id={`scoped-directory-${task.id}`}
            required
            value={directory}
            onChange={(e) => setDirectory(e.target.value)}
            placeholder="Movies/2026；/ 表示任务根目录"
          />
        </Field>
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          任务根：{task.remote_root_path}。输入 / 代表明确选择整个任务根目录。
        </small>
        <div className="my-3 flex flex-wrap items-center gap-2.5">
          <Button
            variant="secondary"
            type="button"
            onClick={() => setOpen(true)}
          >
            选择扫描目录
          </Button>
          <Button disabled={busy || !directory}>扫描所选目录</Button>
        </div>
      </form>
      {open && (
        <DirectoryBrowser
          key={task.id}
          accountId={task.account_id}
          call={call}
          rootConstraint={{
            id: task.remote_root_id,
            path: task.remote_root_path,
          }}
          onClose={() => setOpen(false)}
          onSelect={(_, relative) => {
            setDirectory(relative);
            setOpen(false);
          }}
        />
      )}
    </section>
  );
}

function EventJobs({
  task,
  call,
  act,
  revision,
  onDirectory,
}: {
  task: Task;
  call: Call;
  act: Action;
  revision?: number;
  onDirectory: (value: string) => void;
}) {
  const { seconds } = useConsole();
  const endpoint = base + "/sync-tasks/" + task.id + "/events";
  const { data, error, reload } = usePollingQuery<EventQueue>(
    call,
    endpoint,
    seconds,
  );
  useEffect(() => {
    if (revision) void reload();
  }, [revision, reload]);
  const jobs = data?.items ?? [],
    metrics = data?.metrics;
  const [selected, setSelected] = useState<string[]>([]);
  const { act: run, busy } = useAsyncAction(async () => {
    if (revision === undefined) await reload();
    await act(async () => {}, "");
  });
  const eligible = jobs.filter((j) => !j.pending && j.needs_review);
  const ids = selected.filter((id) => eligible.some((j) => j.id === id));
  const batch = (action: "retry" | "dismiss") => void run(async () => {
    const result = await call<{changed: number; skipped: number}>(endpoint + "/batch", "POST", { ids, action });
    setSelected([]);
    if (result.skipped) return `已处理 ${result.changed} 项，${result.skipped} 项状态已变化`;
  }, action === "retry" ? "已批量重新核对" : "已批量移除核对提示");
  return (
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-label="事件处理队列"
    >
      <h3 className="my-3 text-[15px] font-semibold">事件待处理与核对</h3>
      <EventTelemetry metrics={metrics} />
      <p className="my-2.5 wrap-anywhere text-muted">
        显示最近 100
        项。事件用于发现变化；删除与恢复的最终核对由手动目录扫描完成。
      </p>
      {error && (
        <p className="my-2.5 wrap-anywhere text-muted" role="alert">
          {error}
        </p>
      )}
      {!error && !jobs.length && (
        <p className="my-2.5 wrap-anywhere text-muted">
          暂无待处理提示。事件历史可能遗漏变化，需完整核对时请手动选择目录。
        </p>
      )}
      {!!eligible.length && <div className="my-3 flex flex-wrap items-center gap-2.5">
        <Button variant="secondary" disabled={busy} onClick={() => setSelected(ids.length === eligible.length ? [] : eligible.map((j) => j.id))}>选择全部待核对</Button>
        <Button variant="secondary" disabled={busy || !ids.length} onClick={() => batch("retry")}>批量重试（{ids.length}）</Button>
        <Button variant="secondary" disabled={busy || !ids.length} onClick={async () => {
          if (await confirmAction(`已手动核对所选 ${ids.length} 项，移除提示？`)) batch("dismiss");
        }}>批量移除已核对提示</Button>
      </div>}
      <ul className="divide-y divide-line">
        {jobs.map((j) => (
          <li
            className="min-w-0 py-4"
            key={j.id}
          >
            <strong>{j.name}</strong>
            {!j.pending && j.needs_review && <Field inline>
              <Input type="checkbox" checked={ids.includes(j.id)} onChange={(e) => setSelected(e.target.checked ? [...ids, j.id] : ids.filter((id) => id !== j.id))} />选择此提示
            </Field>}
            <p className="my-2.5 wrap-anywhere text-muted">
              文件 ID {j.file_id} · 父目录 ID {j.parent_id}
            </p>
            <p className="my-2.5 wrap-anywhere text-muted">
              {j.pending
                ? "等待处理"
                : (issues[j.issue_code ?? ""] ?? "请核对目录")}
            </p>
            {j.last_run_id && (
              <small className="block font-normal wrap-anywhere text-xs text-muted">
                <a className="text-accent hover:underline focus-visible:outline-2 focus-visible:outline-accent" href={href("runs", { task_id: task.id, run_id: j.last_run_id })}>运行记录：{j.last_run_id}</a>
              </small>
            )}
            <div className="my-3 flex flex-wrap items-center gap-2.5">
              {j.needs_review && <Button variant="secondary" disabled={busy} onClick={() => void run(async () => {
                const resolved = await call<{directory: string}>(endpoint + "/" + j.id + "/directory");
                onDirectory(resolved.directory);
              }, "已填入父目录，请确认后扫描")}>转到手动扫描父目录</Button>}
              <Button
                variant="secondary"
                disabled={busy || j.pending}
                onClick={() =>
                  void run(
                    () => call(endpoint + "/" + j.id, "POST"),
                    "已重新加入事件队列",
                  )
                }
              >
                重新核对
              </Button>
              {j.needs_review && (
                <Button
                  variant="secondary"
                  disabled={busy}
                  onClick={() =>
                    void run(
                      () => call(endpoint + "/" + j.id, "DELETE"),
                      "已移除核对提示",
                    )
                  }
                >
                  已核对，移除提示
                </Button>
              )}
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
