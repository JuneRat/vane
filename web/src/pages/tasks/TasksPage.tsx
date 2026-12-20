import { OutputTargets } from "./OutputTargets";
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
import { WebhookClients } from "../../components/domain/WebhookClients";
import { diagnosticStatuses, diagnosticTones, runTones } from "../../lib/labels";
import { RunStop, runStatuses } from "../../components/domain/RunDetailPanel";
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
import type { Task, Account, Server, Pending, Action, Call, DiagnosticCheck } from "../../api";
import {
  ArrowLeft,
  ArrowUpRight,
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

export function TasksPage() {
  const { call, seconds } = useConsole(),
    route = useRoute(),
    creating = route.id === "new",
    section = route.section || "sync";
  const [statsTask, setStatsTask] = useState("");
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

  const groups = new Map<string, Task[]>();
  for (const item of taskList || []) {
    const source = showRetired ? item.id : item.source_task_id || item.id;
    const group = groups.get(source) || [];
    if (item.id === source) group.unshift(item);
    else group.push(item);
    groups.set(source, group);
  }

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
          <Card title="新建同步目录">
            <EmptyState title="先连接网盘账号" description="授权后，就能选择要同步的网盘目录。"
              action={<ButtonLink variant="primary" href={href("storage/sources", { add: "task" })}>添加网盘账号</ButtonLink>} />
          </Card>
        ) : creating ? (
          <TaskEditor
            accounts={accounts.data || []}
            servers={servers.data || []}
            call={call}
            act={act}
            onCreated={(saved, failed) => navigate(`tasks/${saved.id}/${failed ? "media" : "sync"}`, { created: failed ? "binding" : "scan" })}
          />
        ) : task ? (
          <>
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="flex min-w-0 items-start gap-2.5">
                <ButtonLink
                  variant="ghost"
                  size="icon"
                  href="#/tasks"
                  aria-label="返回同步目录列表"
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
                      <Badge tone={runTones[task.summary.active_run.status]} dot>
                        {runStatuses[task.summary.active_run.status]}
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

            {!task.retired_at && route.query.get("created") === "binding" && section === "media" && task.summary?.server_count === "0" &&
              <p role="alert" className="text-sm text-warn">同步目录已创建，绑定未保存。请在下方选择服务器并保存，无需重复创建。</p>}
            {!task.retired_at && task.summary?.server_count === "0" && section !== "media" && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-warn-line bg-warn-soft px-4 py-3 text-xs text-warn" role="note">
                <span>要使用直链播放和自动刷库，请先绑定媒体服务器。</span>
                <ButtonLink size="sm" href={href(`tasks/${task.id}/media`)}>前往绑定媒体库</ButtonLink>
              </div>
            )}
            {!task.retired_at && !task.has_records && !task.summary?.active_run &&
              Number(task.summary?.server_count) > 0 && section !== "sync" && (
                <ButtonLink size="sm" href={href(`tasks/${task.id}/sync`)}>前往首次扫描</ButtonLink>
              )}

            <Tabs label="同步目录详情"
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
                  "输出与绑定",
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

            {task.retired_at ? (<div className="space-y-5"><Card title="同步目录已退役" description="保留文件登记、根绑定和播放映射。未完成工作与待核对证据仍保留，此任务不能重新启用。"><p className="text-xs text-muted">退役时间：{date(task.retired_at)}</p><ButtonLink variant="ghost" href={href("activity/runs", {task_id: task.id})}>查看运行历史</ButtonLink><ButtonLink variant="ghost" href={href("activity/files", {task_id: task.id})}>查看受管文件</ButtonLink></Card>{section === "media" && <MediaRefreshStatus key={task.id} taskId={task.id} call={call} seconds={seconds} />}</div>) : section === "settings" ? (
              <div className="space-y-5">
                <TaskEditor
                  key={task.id}
                  task={task}
                  accounts={accounts.data || []}
                  call={call}
                  act={act}
                />
                <WebhookClients
                  key={`${task.id}-webhooks`}
                  taskId={task.id}
                  taskName={task.name}
                />
              </div>
            ) : section === "media" ? (
              <div className="space-y-5">
                <div className="grid grid-cols-1 gap-5 xl:grid-cols-2">
                  <MediaBindings key={task.id + "-bindings"}
                    task={task}
                    servers={servers.data || []}
                    call={call}
                    act={act}
                  />
                  <Prewarm key={task.id}
                    taskId={task.id}
                    call={call}
                    act={act}
                    revision={revision}
                  />
                </div>
                <OutputTargets key={task.id} task={task} call={call} />
                <MediaRefreshStatus key={task.id} taskId={task.id} call={call} seconds={seconds} revision={revision} />
                <details key={task.id + "-stats"} open={statsTask === task.id} className="space-y-3"
                  onToggle={(e) => setStatsTask(e.currentTarget.open ? task.id : "")}>
                  <summary className="cursor-pointer text-sm text-muted">查看播放分流统计</summary>
                  {statsTask === task.id && (
                    <PlaybackStats
                      call={call}
                      seconds={seconds}
                      taskId={task.id}
                      tasks={[task]}
                      servers={servers.data}
                      title="当前目录播放分流"
                    />
                  )}
                </details>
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
              {route.query.get("created") === "scan" && !task.has_records && !task.summary?.active_run && (
                <FirstScanBanner task={task} call={call} />
              )}
              <TaskEventScan key={task.id + "-scan"}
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
          <p className="py-6 text-xs text-muted">{query.error ? "请刷新数据后重试。" : "正在读取同步目录详情…"}</p>
        )
      ) : (
        <Card
          flush
          title={showRetired ? "已退役同步目录" : taskList && `${groups.size} 个同步目录`}
          actions={
            <div className="flex gap-2"><Button variant="ghost" onClick={() => {setShowRetired(!showRetired); setHistoryAfter(null);}}>{showRetired ? "当前同步目录" : "退役历史"}</Button>{!!taskList?.length && !showRetired && <Button onClick={() => navigate("tasks/new")}><Plus size={14} />新建同步目录</Button>}</div>
          }
        >
          {taskList && taskList.length > 0 ? (
            <div className="divide-y divide-line">
              {Array.from(groups, ([source, outputs]) => (
                <section key={source} aria-label={outputs[0].name} className="min-w-0">
                  {!showRetired && <div className="flex flex-wrap items-center gap-2 bg-subtle/50 px-5 py-3 text-xs text-secondary">
                    <FolderSync size={15} className="text-accent"/>
                    <span className="min-w-0 wrap-anywhere">{accounts.data?.find(a => a.id === outputs[0].account_id)?.name || "网盘"} · {outputs[0].remote_root_path}</span>
                    <span className="ml-auto">{outputs.length} 个输出目录</span>
                  </div>}
                  {outputs.map((t) => {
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
                              <Badge tone={runTones[t.summary.active_run.status]} dot>
                                {runStatuses[t.summary.active_run.status]}
                              </Badge>
                            )}
                            {!t.has_records && (
                              <Badge tone="accent">待首次扫描</Badge>
                            )}
                          </div>

                          <div className="text-xs text-secondary wrap-anywhere">
                            {showRetired && <span>{t.remote_root_path} → </span>}
                            {t.source_task_id ? "独立输出" : outputs.length > 1 ? "主输出" : "STRM 输出"} · <code>{t.local_root}</code>
                          </div>
                          <div className="flex flex-wrap items-center gap-2 text-xs">
                            {Number(t.summary?.server_count) > 1 && <Badge tone="info">共享目录</Badge>}
                            {t.summary?.bound_servers?.map(server => <a key={server.id} href={href(`media/servers/${server.id}`)} className="text-secondary wrap-anywhere">{server.name} · {server.server_kind}</a>)}
                            {!t.retired_at && <a className="text-accent" href={href(`tasks/${t.id}/media`)}>输出与绑定</a>}
                          </div>

                          <div className="flex flex-wrap items-center gap-1.5">
                            {!t.retired_at && t.summary?.server_count === "0" && (
                              <a href={href(`tasks/${t.id}/media`)} className="hover:no-underline">
                                <Badge tone="warn" dot>未绑定服务器</Badge>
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
                </section>
              ))}
            </div>
          ) : taskList ? (
            <EmptyState
              icon={FolderSync}
              title={showRetired ? "此页没有退役同步目录" : "还没有同步目录"}
              description={showRetired ? undefined : accounts.data?.length === 0 ? "先连接 115 网盘，再选择要同步的目录。" : "将网盘视频生成本地 STRM 文件，供 Emby 或 Jellyfin 读取。"}
              action={!showRetired && (accounts.data?.length === 0 ?
                <ButtonLink variant="primary" href={href("storage/sources", { add: "task" })}>添加网盘账号</ButtonLink> :
                <Button onClick={() => navigate("tasks/new")}>
                  <Play size={13} />
                  新建首个同步目录
                </Button>
              )}
            />
          ) : (
            <p className="px-4 py-8 text-center text-xs text-muted">
              {(showRetired ? retired.error : query.error) ? "请刷新数据后重试。" : "正在读取同步目录…"}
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

function FirstScanBanner({ task, call }: { task: Task; call: Call }) {
  const [check, setCheck] = useState<DiagnosticCheck | null>(null);
  const { act, busy } = useAsyncAction(async () => {});
  return (
    <div className="space-y-2.5 rounded-xl border border-accent-line bg-accent-soft p-4 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="font-semibold text-ink">下一步 · 目录自检与首次扫描</h3>
        <Button
          type="button"
          size="sm"
          variant="secondary"
          loading={busy}
          onClick={() =>
            void act(async () => {
              setCheck(null);
              setCheck(
                await call<DiagnosticCheck>(
                  `/api/v1/sync-tasks/${task.id}/diagnostics/filesystem`,
                  "POST",
                  { expected_local_root: task.local_root },
                ),
              );
            }, "")
          }
        >
          {busy ? "正在检查写入权限…" : "先运行目录自检"}
        </Button>
      </div>
      <p className="text-xs leading-relaxed text-secondary">
        建议先点击「先运行目录自检」确认 <code className="font-mono text-ink">{task.local_root}</code> 可正常写入与原子替换，再在下方选择一个测试子目录并点击「扫描所选目录」。
      </p>
      {check && (
        <div role="status" className="space-y-1 rounded-lg border border-line bg-surface px-3 py-2 text-xs wrap-anywhere">
          <Badge tone={diagnosticTones[check.status]}>{diagnosticStatuses[check.status]}</Badge>{" "}
          <span>{check.detail}</span>
          {check.advice && <p className="text-secondary">{check.advice}</p>}
        </div>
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
        label="同步目录文件视图"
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
