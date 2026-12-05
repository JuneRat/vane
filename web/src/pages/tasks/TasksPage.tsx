import { Button, ButtonLink } from "../../components/ui/Button";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { date } from "../../lib/format";
import { useConsole, usePageAction } from "../../lib/console";
import { useRoute, navigate, href } from "../../lib/router";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { TaskEditor } from "./TaskEditor";
import { MediaBindings } from "./MediaBindings";
import { TaskEventScan } from "../../components/domain/EventSync";
import { RunStop } from "../../components/domain/RunDetailPanel";
import { Prewarm } from "./Prewarm";
import { PlaybackStats } from "../../components/domain/PlaybackStats";
import { Card } from "../../components/ui/Card";
import { Tabs } from "../../components/ui/Tabs";
import { Badge } from "../../components/ui/Badge";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import type { Task, Account, Server, Action, Call } from "../../api";
export function TaskActions({
  task,
  call,
  act: after,
}: {
  task: Task;
  call: Call;
  act: Action;
}) {
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  return (
    <div className="my-3 flex flex-wrap items-center gap-2.5">
      {!task.has_records && <ButtonLink variant="primary" href={href(`tasks/${task.id}/sync`)}>开始首次扫描</ButtonLink>}
      <Button
        variant={task.has_records ? "secondary" : "ghost"}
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
            const r = await call<{ run_id: string }>(
              `/api/v1/sync-tasks/${task.id}/run`,
              "POST",
              {
                mode: "INCREMENTAL",
                ...(!task.enabled ? { force: true } : {}),
              },
            );
            navigate("runs", { task_id: task.id, run_id: r.run_id });
          }, "运行请求已受理");
        }}
      >
        运行增量
      </Button>
      {task.summary?.active_run && (
        <RunStop run={task.summary.active_run} call={call} act={act} />
      )}
      <ButtonLink variant="ghost" href={href("files", { task_id: task.id })}>
        查看托管文件
      </ButtonLink>
      <ButtonLink
        variant="ghost"
        href={href("files", {
          task_id: task.id,
          status: "CONFLICT_CREATE,CONFLICT_MOVE",
        })}
      >
        查看冲突（{task.summary?.conflict_count || "0"}）
      </ButtonLink>
      {task.summary && task.summary.pending_delete_count !== "0" && (
        <ButtonLink href={href("approvals", { task_id: task.id })}>
          处理待审（{task.summary.pending_delete_count}）
        </ButtonLink>
      )}
      {!task.has_records && <p className="basis-full text-xs text-muted">增量同步仅补近期新增，首次入库请进入任务执行手动扫描 /。</p>}
    </div>
  );
}
export function TasksPage() {
  const { call, seconds } = useConsole(),
    route = useRoute(),
    creating = route.id === "new",
    section = route.section || "sync";
  const query = usePollingQuery<Task[] | Task>(
    call,
    creating ? null : "/api/v1/sync-tasks" + (route.id ? "/" + route.id : ""),
    seconds,
  );
  const accounts = usePollingQuery<Account[]>(call, "/api/v1/accounts"),
    servers = usePollingQuery<Server[]>(
      call,
      route.id && section === "media" ? "/api/v1/media-servers" : null,
    );
  const { act, revision } = usePageAction(query.reload);
  const task =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  return (
    <>
      {query.error && (
        <p
          role="alert"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          数据可能过期：{query.error}
        </p>
      )}
      {route.id ? (
        <>
          <a
            className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent text-accent hover:underline"
            href="#/tasks"
          >
            返回任务列表
          </a>
          {creating ? (
            <TaskEditor
              accounts={accounts.data || []}
              call={call}
              act={act}
              onCreated={(saved) => navigate(`tasks/${saved.id}/sync`)}
            />
          ) : (
            task && (
              <>
                <div className="flex items-center gap-4">
                  <h2 className="text-xl font-semibold">{task.name}</h2>
                  <Badge tone={task.enabled ? "good" : "neutral"}>
                    {task.enabled ? "已启用" : "已停用"}
                  </Badge>
                </div>
                <Tabs
                  items={[
                    ["sync", "同步与事件"],
                    ["settings", "任务设置"],
                    ["media", "媒体库与预热"],
                  ]}
                  value={section}
                  onChange={(s) => navigate(`tasks/${task.id}/${s}`)}
                />
                {(!task.has_records || task.summary?.server_count === "0") && (
                  <div className="flex flex-wrap items-center gap-2 rounded-lg border border-warn px-4 py-3 text-sm" role="note">
                    <span>首次入库：先绑定媒体服务器，再手动扫描 /（任务根目录）。</span>
                    {task.summary?.server_count === "0" && <ButtonLink href={href(`tasks/${task.id}/media`)}>绑定媒体服务器</ButtonLink>}
                    {!task.has_records && section !== "sync" && <ButtonLink href={href(`tasks/${task.id}/sync`)}>前往手动扫描</ButtonLink>}
                  </div>
                )}
                {section === "settings" ? (
                  <TaskEditor
                    key={task.id}
                    task={task}
                    accounts={accounts.data || []}
                    call={call}
                    act={act}
                  />
                ) : section === "media" ? (
                  <>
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
                    <PlaybackStats call={call} seconds={seconds} taskId={task.id} />
                  </>
                ) : (
                  <>
                    <Card>
                      <p className="text-sm text-muted">手动扫描：扫描指定目录，首次入库请选择 /；增量同步：补充近期新增；事件同步：按网盘变更核对文件。</p>
                      <TaskActions task={task} call={call} act={act} />
                    </Card>
                    <TaskEventScan
                      task={task}
                      call={call}
                      act={act}
                      revision={revision}
                    />
                  </>
                )}
              </>
            )
          )}
        </>
      ) : (
        <Card
          title="同步任务"
          description="按目录组织入库，查看同步进度与待处理事项"
          actions={
            <Button onClick={() => navigate("tasks/new")}>新建任务</Button>
          }
        >
          {Array.isArray(query.data) &&
            query.data.map((t) => (
              <article
                className="border-b border-line pb-[18px] last:border-b-0"
                key={t.id}
              >
                <a
                  href={href(`tasks/${t.id}/sync`)}
                  className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent flex min-w-0 flex-wrap items-center gap-2.5 pt-[18px] pb-2 text-ink hover:text-accent hover:no-underline md:gap-[18px]"
                >
                  <div className="min-w-[180px] flex-1 basis-full md:basis-auto">
                    <strong className="text-[15px]">{t.name}</strong>
                    <small className="block font-normal wrap-anywhere text-xs text-muted">
                      {accounts.data?.find((a) => a.id === t.account_id)
                        ?.name || t.account_id}{" "}
                      · {t.remote_root_path} → {t.local_root}
                    </small>
                    <small className="block font-normal wrap-anywhere text-xs text-muted">
                      增量水印：
                      {t.incremental_watermark
                        ? date(t.incremental_watermark)
                        : "尚无"}
                    </small>
                  </div>
                  <Badge tone={t.enabled ? "good" : "neutral"}>
                    {t.enabled ? "已启用" : "已停用"}
                  </Badge>
                  {t.summary?.active_run && <Badge tone="info">正在运行</Badge>}
                  {t.summary?.server_count === "0" && <Badge tone="warn">未绑定媒体库</Badge>}
                  <span className="text-xs">
                    冲突 {t.summary?.conflict_count || "0"} · 待审{" "}
                    {t.summary?.pending_delete_count || "0"}
                    {" · 事件积压 "}{t.summary?.events_pending || "0"}
                    {" · 待核对 "}{t.summary?.events_needs_review || "0"}
                  </span>
                </a>
                <TaskActions task={t} call={call} act={act} />
              </article>
            ))}
          {Array.isArray(query.data) && !query.data.length && (
            <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
              尚未创建同步任务
            </p>
          )}
        </Card>
      )}
    </>
  );
}
