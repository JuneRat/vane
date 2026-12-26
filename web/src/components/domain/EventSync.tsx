import { initialScanLabel } from "../../lib/initialScan";
import { eventLogin } from "../../lib/drivers";
import { submitManual } from "../../api/manual";
import { DataList } from "../ui/DataList";
import { Input, Field, HelpTip } from "../ui/FormControls";
import { Button } from "../ui/Button";
import { Badge } from "../ui/Badge";
import { Card } from "../ui/Card";
import { Modal } from "../ui/Modal";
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
import { CheckCheck, FolderSearch, Play, RotateCcw } from "lucide-react";

function EventTelemetry({ metrics }: { metrics?: EventMetrics }) {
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
    <section
      aria-label="事件请求统计"
      className="rounded-lg border border-line bg-subtle/40 px-3.5 py-3"
    >
      <DataList
        items={[
          ["待处理", metrics.pending],
          ["最长等待", age],
          ["累计目录请求", metrics.directory_requests],
          ["合并省去核对", metrics.merged_reconciliations],
          ["处理批次", metrics.batches],
        ]}
      />
    </section>
  );
}

const issues: Record<string, string> = {
  AUTH_REQUIRED: "事件授权失效，请重新扫码",
  RATE_LIMITED: "事件接口限流，冷却后重试",
  UPSTREAM_UNAVAILABLE: "事件接口暂时不可用，稍后重试",
  COVERAGE_LIMIT: "事件历史超过单轮上限，请手动扫描核对",
  MANUAL_REVIEW: "远端位置或删除状态需手动核对",
  WORK_LIMIT: "目录变化超过自动处理上限，请手动扫描",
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
  const { label, tone, expired } = eventLogin(status);
  const endpoint = base + "/accounts/" + account.id + "/events";
  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          事件同步授权
          <Badge tone={tone} dot>{label}</Badge>
        </span>
      }
      description={`最近完整采集：${date(status?.last_success_at ?? null)}`}
      actions={
        status?.configured && !expired ? (
          <Button
            variant="secondary"
            size="sm"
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
        ) : undefined
      }
    >
      <div className="space-y-4">
        <EventTelemetry metrics={status?.metrics} />
        {status?.coverage_gap && (
          <div
            role="status"
            className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-warn-line bg-warn-soft px-3.5 py-2.5 text-xs text-warn"
          >
            <span>事件可能遗漏变化（{status.gap_start ? date(status.gap_start) : "起点未知"} 至 {status.gap_end ? date(status.gap_end) : "尚未恢复"}）。增量仅检查近期变化，请按需核对指定目录或全量同步。</span>
            <Button
              disabled={!status.gap_end || !status.enabled || !!status.issue_code}
              variant="secondary"
              size="sm"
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
              确认已核对
            </Button>
          </div>
        )}
        {status?.issue_code && (
          <p
            role="status"
            className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger"
          >
            {issues[status.issue_code] ?? status.issue_code}
          </p>
        )}
        {account.status === "ACTIVE" && (
          <QrAuthFlow kind="events" account={account} call={call} act={act} />
        )}
      </div>
    </Card>
  );
}

export function TaskEventScan({
  output,
  events,
  task,
  call,
  act,
  revision,
}: {
  output?: React.ReactNode;
  events: boolean;
  task: Task;
  call: Call;
  act: Action;
  revision?: number;
}) {
  const [directory, setDirectory] = useState("");
  return (
    <div className="space-y-4">
      <ScopedScan output={output}
        task={task}
        call={call}
        act={act}
        directory={directory}
        setDirectory={setDirectory}
      />
      {events && <EventJobs
        task={task}
        call={call}
        act={act}
        revision={revision}
        onDirectory={(value) => {
          setDirectory(value);
          const input = document.getElementById(`scoped-directory-${task.id}`);
          input?.scrollIntoView({ behavior: "smooth", block: "center" });
          input?.focus();
        }}
      />}
    </div>
  );
}

export function ScopedScan({
  output,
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
  output?: React.ReactNode;
  setDirectory: (value: string) => void;
}) {
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const [open, setOpen] = useState(false);

  const firstScan = initialScanLabel(task);
  async function scan(target: string) {
    if (
      busy ||
      !target ||
      (!task.enabled &&
        !(await confirmAction(
          "任务已停用，仍要手动扫描一次？自动更新保持停用。",
        )))
    )
      return;
    void act(async () => {
      const r = await submitManual(call, task.id, {
        mode: "FULL", directory: target,
        ...(!task.enabled ? { force: true } : {}),
      });
      navigate(`tasks/${task.id}/sync`, { request_id: r.request_id });
    }, "指定目录扫描已受理");
  }

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-1.5">
          {firstScan ? "首次同步" : "手动目录扫描"}
          <HelpTip text="递归扫描选中目录，新增、更新与安全物化文件；当前不推进缺失计数或自动删除。首次入库建议先选一个测试子目录，/ 代表整个任务根目录。" />
        </span>
      }
      description={firstScan
        ? task.summary?.initial_scan === "sampled" ? "试扫完成，继续扫描整个目录。" : `${firstScan}。建议先选一个子目录试扫，会实际生成文件。选择 / 会扫描整个同步目录。`
        : undefined}
    >
      {output}
      <form
        className="mt-3 flex flex-wrap items-end gap-2.5 sm:flex-nowrap"
        onSubmit={e => {
          e.preventDefault();
          void scan(directory);
        }}
      >
        <Field className="w-full flex-1">
          <span>相对目录路径</span>
          <Input
            id={`scoped-directory-${task.id}`}
            required
            className="font-mono"
            value={directory}
            onChange={(e) => setDirectory(e.target.value)}
            placeholder="例如 Movies/2026，或输入 / 扫描整个任务根"
          />
        </Field>
        <Button
          variant={firstScan && !directory ? "primary" : "secondary"}
          type="button"
          onClick={() => setOpen(true)}
        >
          <FolderSearch size={14} />
          {firstScan && !directory ? "选择试扫目录" : "选择目录"}
        </Button>
        {!directory ? (
          <Button key="select-root" type="button" variant="secondary" onClick={() => setDirectory("/")}>
            {firstScan ? "选用任务根目录（全扫）" : "选用任务根目录"}
          </Button>
        ) : (
          <Button key="submit" type="submit" disabled={busy} loading={busy}>
            <Play size={14} />
            {firstScan && directory.trim() === "/" ? "扫描整个同步目录" : "扫描所选目录"}
          </Button>
        )}
      </form>

      {open && (
        <Modal
          title="选择要扫描的目录"
          description={`限定在任务根目录 ${task.remote_root_path} 内`}
          size="md"
          onClose={() => setOpen(false)}
        >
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
        </Modal>
      )}
    </Card>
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
  const batch = (action: "retry" | "dismiss") =>
    void run(
      async () => {
        const result = await call<{ changed: number; skipped: number }>(
          endpoint + "/batch",
          "POST",
          { ids, action },
        );
        setSelected([]);
        if (result.skipped)
          return `已处理 ${result.changed} 项，${result.skipped} 项状态已变化`;
      },
      action === "retry" ? "已批量重新核对" : "已批量移除核对提示",
    );

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-1.5">
          事件队列与待核对
          <HelpTip text="同目录静默 15 秒后聚合核对（最长等待 120 秒，每批最多 64 条）。事件不直接删除本地文件；手动扫描用于核对入库，自动缺失删除仍未启用。" />
        </span>
      }
      actions={
        eligible.length > 0 ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              variant="secondary"
              size="sm"
              disabled={busy}
              onClick={() =>
                setSelected(
                  ids.length === eligible.length ? [] : eligible.map((j) => j.id),
                )
              }
            >
              {ids.length === eligible.length ? "取消全选" : "全选待核对"}
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={busy || !ids.length}
              onClick={() => batch("retry")}
            >
              <RotateCcw size={12} />
              重试 ({ids.length})
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={busy || !ids.length}
              onClick={async () => {
                if (
                  await confirmAction(
                    `已手动核对所选 ${ids.length} 项，移除提示？`,
                  )
                )
                  batch("dismiss");
              }}
            >
              <CheckCheck size={12} />
              批量移除
            </Button>
          </div>
        ) : undefined
      }
    >
      <div className="space-y-4">
        {metrics && (
          <details className="space-y-2">
            <summary className="cursor-pointer text-xs text-muted">
              事件统计
              {Number(metrics.pending) > 0 && ` · 待处理 ${metrics.pending}`}
              {Number(metrics.needs_review) > 0 && ` · 待核对 ${metrics.needs_review}`}
            </summary>
            <EventTelemetry metrics={metrics} />
          </details>
        )}

        {error && (
          <p role="alert" className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
            {error}
          </p>
        )}

        {!error && !data && <p className="text-xs text-muted">正在读取事件…</p>}
        {!error && data && !jobs.length && (
          <p className="text-xs text-muted">暂无待处理或待核对事件</p>
        )}
        {jobs.length > 0 && (
          <ul className="divide-y divide-line">
            {jobs.map((j) => (
              <li
                className="flex flex-col gap-2 py-3 first:pt-0 last:pb-0 md:flex-row md:items-center md:justify-between"
                key={j.id}
              >
                <div className="flex min-w-0 items-start gap-2.5">
                  {!j.pending && j.needs_review && (
                    <Input
                      type="checkbox"
                      aria-label={`选择 ${j.name}`}
                      className="mt-1"
                      checked={ids.includes(j.id)}
                      onChange={(e) =>
                        setSelected(
                          e.target.checked
                            ? [...ids, j.id]
                            : ids.filter((id) => id !== j.id),
                        )
                      }
                    />
                  )}
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-[13px] font-medium text-ink wrap-anywhere">
                        {j.name}
                      </span>
                      <Badge tone={j.pending ? "info" : "warn"} dot>
                        {j.pending
                          ? "等待处理"
                          : (issues[j.issue_code ?? ""] ?? "需手动核对")}
                      </Badge>
                    </div>
                    <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-muted">
                      <details>
                        <summary className="cursor-pointer">查看标识</summary>
                        文件 ID {j.file_id} · 父目录 ID {j.parent_id}
                      </details>
                      {j.last_run_id && (
                        <a
                          className="text-accent hover:underline"
                          href={href("activity/runs", {
                            task_id: task.id,
                            run_id: j.last_run_id,
                          })}
                        >
                          查看运行
                        </a>
                      )}
                    </div>
                  </div>
                </div>
                <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                  {j.needs_review && (
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          const resolved = await call<{ directory: string }>(
                            endpoint + "/" + j.id + "/directory",
                          );
                          onDirectory(resolved.directory);
                        }, "已填入父目录，请确认后扫描")
                      }
                    >
                      填入父目录
                    </Button>
                  )}
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={busy || j.pending}
                    onClick={() =>
                      void run(
                        () => call(endpoint + "/" + j.id, "POST"),
                        "已重新加入事件队列",
                      )
                    }
                  >
                    重试
                  </Button>
                  {j.needs_review && (
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busy}
                      onClick={() =>
                        void run(
                          () => call(endpoint + "/" + j.id, "DELETE"),
                          "已移除核对提示",
                        )
                      }
                    >
                      移除
                    </Button>
                  )}
                </div>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Card>
  );
}
