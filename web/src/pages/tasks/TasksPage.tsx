import { initialScanLabel } from "../../lib/initialScan";
import { driverOf, supportsSync } from "../../lib/drivers";
import { OutputRow } from "../../components/domain/OutputRow";
import { OutputTargets } from "./OutputTargets";
import { useState } from "react";
import { Button, ButtonLink } from "../../components/ui/Button";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { useConsole, usePageAction } from "../../lib/console";
import { useRoute, navigate, href } from "../../lib/router";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { ServerEditor } from "../servers/ServerEditor";
import { TaskEditor } from "./TaskEditor";
import { MediaBindings } from "./MediaBindings";
import { MediaRefreshStatus } from "./MediaRefreshStatus";
import { ScopedScan, TaskEventScan } from "../../components/domain/EventSync";
import { submitManual } from "../../api/manual";
import { LibraryRequests } from "../../components/domain/LibraryRequests";
import { WebhookClients } from "../../components/domain/WebhookClients";
import { runTones } from "../../lib/labels";
import { runStatuses } from "../../lib/labels";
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
  account,
}: {
  account?: Account;
  task: Task;
  call: Call;
  act: Action;
  onQuickScan?: () => void;
}) {
  const { capabilities } = driverOf(account);
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {capabilities.sync && onQuickScan && (
        <Button
          variant={initialScanLabel(task) ? "primary" : "secondary"}
          size="sm"
          onClick={onQuickScan}
        >
          <FolderSearch size={13} />
          {!initialScanLabel(task) ? "手动扫描" : task.has_records ? "继续扫描" : "首次扫描"}
        </Button>
      )}
      {capabilities.incremental && <Button
        variant="secondary"
        size="sm"
        disabled={busy}
        onClick={async () => {
          if (
            !task.enabled &&
            !(await confirmAction(
              "任务已停用，仍要手动运行一次？自动更新保持停用。",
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
      </Button>}
      {task.summary?.active_run && (
        <RunStop run={task.summary.active_run} call={call} act={act} />
      )}
    </div>
  );
}

type CreationProbe = { id: string; root: string; check?: DiagnosticCheck };

export function TasksPage() {
  // Carry only the saved output check across creation → detail. Reset all other state per task.
  const { id } = useRoute();
  const [probe, setProbe] = useState<CreationProbe>();
  if (probe && id !== "new" && probe.id !== id) setProbe(undefined);
  return <TaskView key={id || "list"} probe={probe} setProbe={setProbe} />;
}

function TaskView({ probe, setProbe }: { probe?: CreationProbe; setProbe: (probe?: CreationProbe) => void }) {
  const { call, seconds, idlePaused } = useConsole(),
    route = useRoute(),
    creating = route.id === "new",
    section = route.section || "sync";
  const [statsTask, setStatsTask] = useState("");
  const [scanTask, setScanTask] = useState<Task | null>(null);
  const [scanDir, setScanDir] = useState("");

  const query = usePollingQuery<Task[] | Task>(
    call,
    creating ? null : "/api/v1/sync-tasks" + (route.id ? "/" + route.id : ""),
    data => seconds || (idlePaused && (Array.isArray(data)
      ? data.some(t => t.summary?.active_run)
      : data?.summary?.active_run) ? 10 : 0),
  );
  const accounts = usePollingQuery<Account[]>(call, "/api/v1/accounts"),
    servers = usePollingQuery<Server[]>(
      call,
      creating || (route.id && section === "media")
        ? "/api/v1/media-servers"
        : null,
    );
  const { act, revision } = usePageAction(query.reload);
  const { act: serverAction } = usePageAction(servers.reload);
  const [addingServer, setAddingServer] = useState(false);
  const addServer = <Button type="button" variant="secondary" size="sm" disabled={!servers.data || !!servers.error}
    onClick={() => setAddingServer(true)}>添加媒体服务器</Button>;
  const task =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  const taskList = Array.isArray(query.data) ? query.data : undefined;

  const syncAccounts = accounts.data?.filter(supportsSync) ?? [];
  const owner = accounts.data?.find(a => a.id === task?.account_id);
  const capabilities = driverOf(owner).capabilities;
  const groups = new Map<string, Task[]>();
  for (const item of taskList || []) {
    const source = item.source_task_id || item.id;
    const group = groups.get(source) || [];
    if (item.id === source) group.unshift(item);
    else group.push(item);
    groups.set(source, group);
  }

  return (
    <div className="space-y-5">
      {addingServer && <ServerEditor peers={servers.data || []} call={call} act={serverAction}
        onCancel={() => setAddingServer(false)} onCreated={() => setAddingServer(false)} />}
      {(query.error) && (
        <p
          role="alert"
          className="rounded-lg border border-warn-line bg-warn-soft px-3.5 py-2.5 text-xs text-warn"
        >
          数据可能过期：{query.error}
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
        ) : creating && !syncAccounts.length ? (
          <EmptyState title="暂无支持目录同步的账号" action={<ButtonLink href={href("storage/sources")}>管理网盘账号</ButtonLink>} />
        ) : creating ? (
          <>
            {servers.error && <p role="alert" className="text-xs text-warn">媒体服务器读取失败，可稍后绑定。{servers.error}</p>}
            <TaskEditor addServer={addServer}
              accounts={syncAccounts}
              servers={servers.data || []}
              call={call}
              act={act}
              onCreated={(saved, failed, check) => {
                setProbe({id:saved.id, root:saved.local_root, check});
                navigate(`tasks/${saved.id}/${failed ? "media" : "sync"}`, failed ? {created:"binding"} : {});
              }}
            />
          </>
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
                      {task.enabled ? "已启用" : "已停用"}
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
              <TaskQuickActions account={owner} task={task} call={call} act={act} />
            </div>

            {route.query.get("created") === "binding" && section === "media" && task.summary?.server_count === "0" &&
              <p role="alert" className="text-sm text-warn">同步目录已创建，绑定未保存。请在下方选择服务器并保存，无需重复创建。</p>}
            {section === "sync" && task.summary?.initial_scan === "failed" && !task.summary.active_run &&
              <ButtonLink size="sm" href={href("activity/runs", { task_id: task.id })}>查看扫描失败记录</ButtonLink>}
            {section === "sync" && initialScanLabel(task) &&
              <OutputRow key={JSON.stringify([task.id,task.local_root])} task={task} current call={call}
                onRetry={() => setProbe(undefined)}
                initialCheck={probe?.id === task.id && probe.root === task.local_root ? probe.check : undefined} />}
            {initialScanLabel(task) &&
              section !== "sync" && (
                <ButtonLink size="sm" href={href(`tasks/${task.id}/sync`)}>{task.has_records ? "继续扫描" : "前往首次扫描"}</ButtonLink>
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

            {section === "settings" ? (
              <div className="space-y-5">
                <TaskEditor
                  key={task.id}
                  task={task}
                  accounts={syncAccounts}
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
                  {servers.error && <p role="alert">媒体服务器读取失败。{servers.error}</p>}
                  <MediaBindings addServer={addServer} key={task.id + "-bindings"}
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
              {!accounts.data ? <p>{accounts.error || "正在读取账号能力…"}</p> : !capabilities.sync ?
                <p role="alert">当前驱动不支持目录同步，请检查账号配置。</p> :
              <TaskEventScan events={capabilities.events} key={task.id + "-scan"}
                task={task}
                call={call}
                act={act}
                revision={revision}
              />}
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
          title={taskList && `${groups.size} 个同步目录`}
          actions={
            <div className="flex gap-2">{!!taskList?.length && <Button onClick={() => navigate("tasks/new")}><Plus size={14} />新建同步目录</Button>}</div>
          }
        >
          {taskList && taskList.length > 0 ? (
            <div className="divide-y divide-line">
              {Array.from(groups, ([source, outputs]) => (
                <section key={source} aria-label={outputs[0].name} className="min-w-0">
                  {<div className="flex flex-wrap items-center gap-2 bg-subtle/50 px-5 py-3 text-xs text-secondary">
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
                              {t.enabled ? "已启用" : "已停用"}
                            </Badge>
                            {t.summary?.active_run && (
                              <Badge tone={runTones[t.summary.active_run.status]} dot>
                                {runStatuses[t.summary.active_run.status]}
                              </Badge>
                            )}
                            {t.summary?.output_review && <Badge tone="warn">输出范围未知，请手动核对</Badge>}
                            {t.summary?.output_catchup?.length ? <span className="text-warn wrap-anywhere">待补同步 · {t.summary.output_catchup.map(path => path || "根目录本层").join("、")}</span> : null}
                            {initialScanLabel(t) && (
                              <Badge tone="accent">{initialScanLabel(t)}</Badge>
                            )}
                          </div>

                          <div className="text-xs text-secondary wrap-anywhere">
                            {t.source_task_id ? "独立输出" : outputs.length > 1 ? "主输出" : "STRM 输出"} · <code>{t.local_root}</code>
                          </div>
                          <div className="flex flex-wrap items-center gap-2 text-xs">
                            {Number(t.summary?.server_count) > 1 && <Badge tone="info">共享目录</Badge>}
                            {t.summary?.bound_servers?.map(server => <a key={server.id} href={href(`media/servers/${server.id}`)} className="text-secondary wrap-anywhere">{server.name} · {server.server_kind}</a>)}
                            {<a className="text-accent" href={href(`tasks/${t.id}/media`)}>输出与绑定</a>}
                          </div>

                          <div className="flex flex-wrap items-center gap-1.5">
                            {t.summary?.server_count === "0" && (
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
                            account={accounts.data?.find(a => a.id === t.account_id)}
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
              title={"还没有同步目录"}
              description={accounts.data?.length === 0 ? "先连接网盘账号，再选择要同步的目录。" : "将网盘视频生成本地 STRM 文件，供 Emby 或 Jellyfin 读取。"}
              action={(accounts.data?.length === 0 ?
                <ButtonLink variant="primary" href={href("storage/sources", { add: "task" })}>添加网盘账号</ButtonLink> :
                <Button onClick={() => navigate("tasks/new")}>
                  <Play size={13} />
                  新建首个同步目录
                </Button>
              )}
            />
          ) : (
            <p className="px-4 py-8 text-center text-xs text-muted">
              {(query.error) ? "请刷新数据后重试。" : "正在读取同步目录…"}
            </p>
          )}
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
