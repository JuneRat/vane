import { useState } from "react";
import { Button, ButtonLink } from "../../components/ui/Button";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { date } from "../../lib/format";
import { useConsole, usePageAction } from "../../lib/console";
import { useRoute, navigate, href } from "../../lib/router";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { TaskEditor } from "./TaskEditor";
import { MediaBindings } from "./MediaBindings";
import { MediaRefreshStatus } from "./MediaRefreshStatus";
import { ScopedScan, TaskEventScan } from "../../components/domain/EventSync";
import { submitManual } from "../../api/manual";
import { LibraryRequests } from "../../components/domain/LibraryRequests";
import { RunStop } from "../../components/domain/RunDetailPanel";
import { Prewarm } from "./Prewarm";
import { PlaybackStats } from "../../components/domain/PlaybackStats";
import { ManagedFiles } from "../ManagedFilesPage";
import { Approvals } from "../ApprovalsPage";
import { Card } from "../../components/ui/Card";
import { Tabs, SegmentedControl } from "../../components/ui/Tabs";
import { Badge } from "../../components/ui/Badge";
import { Drawer } from "../../components/ui/Drawer";
import { EmptyState } from "../../components/ui/EmptyState";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import type { Task, Account, Server, Pending, Action, Call } from "../../api";
import {
  ArrowLeft,
  ArrowUpRight,
  Flame,
  FolderSearch,
  FolderSync,
  Play,
  Plus,
  RefreshCw,
} from "lucide-react";

function TaskQuickActions({
  task,
  call,
  act: after,
  onQuickScan,
}: {
  task: Task;
  call: Call;
  act: Action;
  onQuickScan?: () => void;
}) {
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  if (task.retired_at) return null;
  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {onQuickScan && (
        <Button
          variant={task.has_records ? "secondary" : "primary"}
          size="sm"
          onClick={onQuickScan}
        >
          <FolderSearch size={13} />
          {task.has_records ? "手动扫描" : "首次扫描"}
        </Button>
      )}
      <Button
        variant="secondary"
        size="sm"
        disabled={busy}
        onClick={async () => {
          if (
            !task.enabled &&
            !(await confirmAction(
              "任务已停用，仍要手动运行一次？定时调度保持停用。",
            ))
          )
            return;
          void act(async () => {
            const r = await submitManual(call, task.id, {
              mode: "INCREMENTAL",
              ...(!task.enabled ? { force: true } : {}),
            });
            navigate(`tasks/${task.id}/sync`, { request_id: r.request_id });
          }, "增量运行已受理");
        }}
      >
        <RefreshCw size={12} />
        增量
      </Button>
      {task.summary?.active_run && (
        <RunStop run={task.summary.active_run} call={call} act={act} />
      )}
    </div>
  );
}

function prewarmBadge(task: Task) {
  if (task.retired_at) return null;
  const s = task.summary;
  if (!s) return null;
  if (s.prewarm_manual_requested || s.prewarm_status === "RUNNING")
    return { label: "预热运行中", tone: "info" as const };
  const modes: string[] = [];
  if (s.prewarm_auto_new) modes.push("自动");
  if (s.prewarm_enabled) modes.push("定时");
  if (modes.length) {
    const pending = s.prewarm_automatic_pending && s.prewarm_automatic_pending !== "0"
      ? ` · 待处理 ${s.prewarm_automatic_pending}`
      : "";
    return { label: `预热 ${modes.join("+")}${pending}`, tone: "good" as const };
  }
  return { label: "预热未开启", tone: "neutral" as const };
}

export function TasksPage() {
  const { call, seconds } = useConsole(),
    route = useRoute(),
    creating = route.id === "new",
    section = route.section || "sync";
  const [showRetired, setShowRetired] = useState(false);
  const [historyAfter, setHistoryAfter] = useState<string | null>(null);
  const retired = usePollingQuery<{items: Task[]; next: string | null}>(call, !route.id && showRetired ? `/api/v1/sync-tasks?retired=true${historyAfter ? `&after=${historyAfter}` : ""}` : null, seconds);
  const [scanTask, setScanTask] = useState<Task | null>(null);
  const [scanDir, setScanDir] = useState("");

  const query = usePollingQuery<Task[] | Task>(
    call,
    creating ? null : "/api/v1/sync-tasks" + (route.id ? "/" + route.id : ""),
    seconds,
  );
  const accounts = usePollingQuery<Account[]>(call, "/api/v1/accounts"),
    servers = usePollingQuery<Server[]>(
      call,
      creating || (route.id && section === "media")
        ? "/api/v1/media-servers"
        : null,
    );
  const { act, revision } = usePageAction(query.reload);
  const task =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  const taskList = showRetired ? retired.data?.items : Array.isArray(query.data) ? query.data : undefined;

  return (
    <div className="space-y-5">
      {(query.error || retired.error) && (
        <p
          role="alert"
          className="rounded-lg border border-warn-line bg-warn-soft px-3.5 py-2.5 text-xs text-warn"
        >
          数据可能过期：{retired.error || query.error}
        </p>
      )}

      {route.id ? (
        creating && !accounts.data ? (
          <p role="status" className="text-sm text-muted">{accounts.error || "正在读取网盘账号…"}</p>
        ) : creating && !accounts.data?.length ? (
          <Card title="新建同步任务">
            <EmptyState title="先连接网盘账号" description="授权后，就能选择要同步的网盘目录。"
              action={<ButtonLink variant="primary" href={href("storage/sources")}>添加网盘账号</ButtonLink>} />
          </Card>
        ) : creating ? (
          <TaskEditor
            accounts={accounts.data || []}
            servers={servers.data || []}
            call={call}
            act={act}
            onCreated={(saved) => navigate(`tasks/${saved.id}/sync`)}
          />
        ) : task ? (
          <>
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="flex min-w-0 items-start gap-2.5">
                <ButtonLink
                  variant="ghost"
                  size="icon"
                  href="#/tasks"
                  aria-label="返回任务列表"
                >
                  <ArrowLeft size={16} />
                </ButtonLink>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="text-lg font-semibold tracking-tight text-ink wrap-anywhere">
                      {task.name}
                    </h2>
                    <Badge tone={task.enabled ? "good" : "neutral"} dot>
                      {task.retired_at ? "已退役" : task.enabled ? "已启用" : "已停用"}
                    </Badge>
                    {task.summary?.active_run && (
                      <Badge tone="info" dot>
                        运行中 #{task.summary.active_run.run_seq}
                      </Badge>
                    )}
                  </div>
                  <p className="mt-0.5 font-mono text-xs text-muted wrap-anywhere">
                    {accounts.data?.find((a) => a.id === task.account_id)?.name ||
                      task.account_id}
                    {" · "}
                    {task.remote_root_path} → {task.local_root}
                  </p>
                </div>
              </div>
              <TaskQuickActions task={task} call={call} act={act} />
            </div>

            {!task.retired_at && (!task.has_records || task.summary?.server_count === "0") && (
              <div
                className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-warn-line bg-warn-soft px-4 py-3 text-xs text-warn"
                role="note"
              >
                <span>
                  {task.summary?.server_count === "0"
                    ? "尚未绑定媒体服务器：请先绑定 Emby/Jellyfin 媒体库，再执行首次手动扫描。"
                    : "尚未执行首次入库：在下方选择一个小测试目录（或 / 根目录）开始扫描。"}
                </span>
                <div className="flex items-center gap-2">
                  {task.summary?.server_count === "0" && section !== "media" && (
                    <ButtonLink size="sm" href={href(`tasks/${task.id}/media`)}>
                      前往绑定媒体库
                    </ButtonLink>
                  )}
                  {!task.has_records && section !== "sync" && (
                    <ButtonLink size="sm" href={href(`tasks/${task.id}/sync`)}>
                      前往首次扫描
                    </ButtonLink>
                  )}
                </div>
              </div>
            )}

            <Tabs
              items={[
                [
                  "sync",
                  "同步与事件",
                  task.summary?.events_needs_review &&
                  task.summary.events_needs_review !== "0" ? (
                    <Badge tone="warn">{task.summary.events_needs_review}</Badge>
                  ) : null,
                ],
                [
                  "media",
                  "媒体库与预热",
                  task.summary?.server_count === "0" ? (
                    <Badge tone="warn">未绑定</Badge>
                  ) : null,
                ],
                [
                  "files",
                  "文件与审批",
                  Number(task.summary?.conflict_count || 0) +
                    Number(task.summary?.pending_delete_count || 0) >
                  0 ? (
                    <Badge tone="danger">
                      {Number(task.summary?.conflict_count || 0) +
                        Number(task.summary?.pending_delete_count || 0)}
                    </Badge>
                  ) : null,
                ],
                ["settings", "规则与设置"],
              ]}
              value={section}
              onChange={(s) => navigate(`tasks/${task.id}/${s}`)}
            />

            {task.retired_at ? (<div className="space-y-5"><Card title="任务已退役" description="保留文件登记、根绑定和播放映射。未完成工作与待核对证据仍保留，此任务不能重新启用。"><p className="text-xs text-muted">退役时间：{date(task.retired_at)}</p><ButtonLink variant="ghost" href={href("activity/runs", {task_id: task.id})}>查看运行历史</ButtonLink><ButtonLink variant="ghost" href={href("activity/files", {task_id: task.id})}>查看受管文件</ButtonLink></Card>{section === "media" && <MediaRefreshStatus key={task.id} taskId={task.id} call={call} seconds={seconds} />}</div>) : section === "settings" ? (
              <TaskEditor
                key={task.id}
                task={task}
                accounts={accounts.data || []}
                call={call}
                act={act}
              />
            ) : section === "media" ? (
              <div className="space-y-5">
                <div className="grid grid-cols-1 gap-5 xl:grid-cols-2">
                  <MediaBindings
                    task={task}
                    servers={servers.data || []}
                    call={call}
                    act={act}
                  />
                  <Prewarm
                    taskId={task.id}
                    call={call}
                    act={act}
                    revision={revision}
                  />
                </div>
                <MediaRefreshStatus key={task.id} taskId={task.id} call={call} seconds={seconds} revision={revision} />
                <PlaybackStats
                  call={call}
                  seconds={seconds}
                  taskId={task.id}
                  tasks={[task]}
                  servers={servers.data}
                  title="本任务播放分流"
                />
              </div>
            ) : section === "files" ? (
              <TaskFilesAndApprovals
                task={task}
                call={call}
                act={act}
                revision={revision}
                seconds={seconds}
              />
            ) : (
              <>
              <TaskEventScan
                task={task}
                call={call}
                act={act}
                revision={revision}
              />
              <LibraryRequests key={task.id} taskId={task.id} call={call} seconds={seconds} revision={revision} />
              </>
            )}
          </>
        ) : (
          <p className="py-6 text-xs text-muted">正在读取任务详情…</p>
        )
      ) : (
        <Card
          flush
          title={showRetired ? "已退役任务" : "同步任务"}
          description="每个任务连接一个网盘目录和本地目录。首次入库请手动扫描。"
          actions={
            <div className="flex gap-2"><Button variant="ghost" onClick={() => {setShowRetired(!showRetired); setHistoryAfter(null);}}>{showRetired ? "日常任务" : "退役历史"}</Button>{!!taskList?.length && !showRetired && <Button onClick={() => navigate("tasks/new")}><Plus size={14} />新建任务</Button>}</div>
          }
        >
          {taskList && taskList.length > 0 ? (
            <div className="divide-y divide-line">
              {taskList.map((t) => {
                const pw = prewarmBadge(t);
                const bound = t.summary?.bound_servers || [];
                const conflicts = Number(t.summary?.conflict_count || 0);
                const pendingDeletes = Number(
                  t.summary?.pending_delete_count || 0,
                );
                const needsReview = Number(t.summary?.events_needs_review || 0);
                return (
                  <article
                    key={t.id}
                    className="flex flex-col gap-3 px-4 py-4 transition-colors hover:bg-subtle/35 md:px-5 lg:flex-row lg:items-center lg:justify-between"
                  >
                    <div className="min-w-0 flex-1 space-y-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <a
                          href={href(`tasks/${t.id}/sync`)}
                          className="text-[15px] font-semibold text-ink hover:text-accent hover:no-underline"
                        >
                          {t.name}
                        </a>
                        <Badge tone={t.enabled ? "good" : "neutral"} dot>
                          {t.retired_at ? "已退役" : t.enabled ? "已启用" : "已停用"}
                        </Badge>
                        {t.summary?.active_run && (
                          <Badge tone="info" dot>
                            运行中 #{t.summary.active_run.run_seq}
                          </Badge>
                        )}
                        {!t.has_records && (
                          <Badge tone="accent">待首次扫描</Badge>
                        )}
                      </div>

                      <div className="font-mono text-xs text-muted wrap-anywhere">
                        {accounts.data?.find((a) => a.id === t.account_id)
                          ?.name || t.account_id}
                        {" · "}
                        {t.remote_root_path} → {t.local_root}
                        {t.incremental_watermark && (
                          <span className="ml-2 text-[11px]">
                            · 水印 {date(t.incremental_watermark)}
                          </span>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        {bound.length > 0 ? (
                          bound.map((s) => (
                            <a
                              key={s.id}
                              href={href(`tasks/${t.id}/media`)}
                              className="hover:no-underline"
                            >
                              <Badge tone="neutral">
                                {s.name} ({s.server_kind})
                              </Badge>
                            </a>
                          ))
                        ) : t.summary?.server_count === "0" ? (
                          <a
                            href={href(`tasks/${t.id}/media`)}
                            className="hover:no-underline"
                          >
                            <Badge tone="warn" dot>
                              未绑定媒体库
                            </Badge>
                          </a>
                        ) : (
                          <Badge tone="neutral">
                            已绑 {t.summary?.server_count} 个服务器
                          </Badge>
                        )}

                        {pw && (
                          <a
                            href={href(`tasks/${t.id}/media`)}
                            className="hover:no-underline"
                          >
                            <Badge tone={pw.tone}>
                              <Flame size={11} />
                              {pw.label}
                            </Badge>
                          </a>
                        )}

                        {conflicts > 0 && (
                          <a
                            href={href(`tasks/${t.id}/files`)}
                            className="hover:no-underline"
                          >
                            <Badge tone="danger" dot>
                              冲突 {conflicts}
                            </Badge>
                          </a>
                        )}
                        {pendingDeletes > 0 && (
                          <a
                            href={href(`tasks/${t.id}/files`)}
                            className="hover:no-underline"
                          >
                            <Badge tone="warn" dot>
                              待审删除 {pendingDeletes}
                            </Badge>
                          </a>
                        )}
                        {needsReview > 0 && (
                          <a
                            href={href(`tasks/${t.id}/sync`)}
                            className="hover:no-underline"
                          >
                            <Badge tone="warn" dot>
                              待核对事件 {needsReview}
                            </Badge>
                          </a>
                        )}
                      </div>
                    </div>

                    <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                      <TaskQuickActions
                        task={t}
                        call={call}
                        act={act}
                        onQuickScan={() => {
                          setScanTask(t);
                          setScanDir("");
                        }}
                      />
                      <ButtonLink
                        variant="ghost"
                        size="sm"
                        href={href(`tasks/${t.id}/sync`)}
                      >
                        详情
                        <ArrowUpRight size={13} />
                      </ButtonLink>
                    </div>
                  </article>
                );
              })}
            </div>
          ) : taskList ? (
            <EmptyState
              icon={FolderSync}
              title={showRetired ? "此页没有退役任务" : "还没有同步任务"}
              description={showRetired ? undefined : accounts.data?.length === 0 ? "先连接 115 网盘，再选择要同步的目录。" : "将网盘视频生成本地 STRM 文件，供 Emby 或 Jellyfin 读取。"}
              action={!showRetired && (accounts.data?.length === 0 ?
                <ButtonLink variant="primary" href={href("storage/sources")}>添加网盘账号</ButtonLink> :
                <Button onClick={() => navigate("tasks/new")}>
                  <Play size={13} />
                  新建首个同步任务
                </Button>
              )}
            />
          ) : (
            <p className="px-4 py-8 text-center text-xs text-muted">
              正在读取同步任务…
            </p>
          )}
          {showRetired && <div className="flex gap-2 px-4 pb-3"><Button variant="ghost" size="sm" disabled={!historyAfter} onClick={() => setHistoryAfter(null)}>第一页</Button><Button variant="ghost" size="sm" disabled={!retired.data?.next} onClick={() => setHistoryAfter(retired.data!.next)}>下一页</Button></div>}
        </Card>
      )}

      {scanTask && (
        <Drawer
          title={`手动扫描 · ${scanTask.name}`}
          description="选择一个子目录（或 / 根目录）执行核对入库"
          onClose={() => setScanTask(null)}
        >
          <ScopedScan
            task={scanTask}
            call={call}
            act={async (fn, msg) => {
              await act(fn, msg);
              setScanTask(null);
            }}
            directory={scanDir}
            setDirectory={setScanDir}
          />
        </Drawer>
      )}
    </div>
  );
}

function TaskFilesAndApprovals({
  task,
  call,
  act,
  revision,
  seconds,
}: {
  task: Task;
  call: Call;
  act: Action;
  revision: number;
  seconds: number;
}) {
  const [sub, setSub] = useState<"files" | "approvals">(
    task.summary && task.summary.pending_delete_count !== "0"
      ? "approvals"
      : "files",
  );
  const pending = usePollingQuery<Pending[]>(
    call,
    sub === "approvals"
      ? `/api/v1/pending-deletes?limit=200&task_id=${task.id}`
      : null,
    seconds,
  );
  return (
    <div className="space-y-4">
      <SegmentedControl
        label="任务文件视图"
        value={sub}
        onChange={(v) => setSub(v as "files" | "approvals")}
        items={[
          ["files", "托管文件"],
          [
            "approvals",
            "删除审批",
            task.summary && task.summary.pending_delete_count !== "0" ? (
              <Badge tone="warn">{task.summary.pending_delete_count}</Badge>
            ) : null,
          ],
        ]}
      />
      {sub === "files" ? (
        <ManagedFiles
          call={call}
          act={act}
          tasks={[task]}
          revision={revision}
          pollSeconds={seconds}
          fixedTaskId={task.id}
          onRuns={() => navigate("activity/runs", { task_id: task.id })}
        />
      ) : (
        <Approvals
          pending={pending.data || []}
          tasks={[task]}
          call={call}
          act={act}
          reload={pending.reload}
        />
      )}
    </div>
  );
}
