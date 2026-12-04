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
      <Button
        variant="secondary"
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
              onCreated={() => navigate("tasks")}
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
                  className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent flex min-w-0 flex-wrap items-center gap-2.5 border-b border-line py-[18px] text-ink hover:text-accent hover:no-underline last:border-b-0 md:gap-[18px]"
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
                  <span className="text-xs">
                    冲突 {t.summary?.conflict_count || "0"} · 待审{" "}
                    {t.summary?.pending_delete_count || "0"}
                  </span>
                </a>
                <TaskActions task={t} call={call} act={act} />
                <a
                  className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent text-accent hover:underline text-xs"
                  href={href(`tasks/${t.id}/sync`)}
                >
                  管理任务
                </a>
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
