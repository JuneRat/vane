import { Button, ButtonLink } from "../../components/ui/Button";
import { useConsole, usePageAction } from "../../lib/console";
import { useRoute, href, navigate } from "../../lib/router";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { ServerEditor } from "./ServerEditor";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import type { Server, Task } from "../../api";
import { PlaybackStats } from "../../components/domain/PlaybackStats";
export function ServersPage() {
  const { call, seconds } = useConsole(),
    route = useRoute(),
    creating = route.id === "new";
  const query = usePollingQuery<Server[] | Server>(
    call,
    creating
      ? null
      : "/api/v1/media-servers" + (route.id ? "/" + route.id : ""),
    seconds,
  );
  const { act } = usePageAction(query.reload);
  const tasks = usePollingQuery<Task[]>(call, route.id && !creating ? "/api/v1/sync-tasks" : null, seconds);
  const server =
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
          {(creating || server) && (
            <ServerEditor
              key={route.id}
              server={server}
              call={call}
              act={act}
              onCreated={(saved) => navigate(`servers/${saved.id}`)}
            >
              {server && <>
                <Card title="已绑定的同步任务">
                  {tasks.error && <p role="alert" className="text-sm text-warn">任务名称读取失败：{tasks.error}</p>}
                  {server.bound_tasks?.length ? <ul className="divide-y divide-line">
                    {server.bound_tasks.map((id) => <li key={id} className="py-2"><ButtonLink href={href(`tasks/${id}/media`)}><span className="min-w-0 wrap-anywhere whitespace-normal">{tasks.data?.find((task) => task.id === id)?.name || `名称未知（${id}）`}</span></ButtonLink></li>)}
                  </ul> : <p className="py-2 text-sm text-muted">尚未绑定同步任务。<ButtonLink href="#/tasks">前往任务绑定</ButtonLink></p>}
                </Card>
                <PlaybackStats call={call} seconds={seconds} serverId={server.id} tasks={tasks.data} servers={[server]} />
              </>}
            </ServerEditor>
          )}
        </>
      ) : (
        <Card
          title="媒体服务器"
          description="连接 Emby / Jellyfin，配置代理路由与媒体库"
          actions={
            <Button onClick={() => navigate("servers/new")}>添加服务器</Button>
          }
        >
          {Array.isArray(query.data) &&
            query.data.map((s) => (
              <a
                key={s.id}
                className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent flex min-w-0 flex-wrap items-center gap-2.5 border-b border-line py-[18px] text-ink hover:text-accent hover:no-underline last:border-b-0 md:gap-[18px]"
                href={href("servers/" + s.id)}
              >
                <div className="min-w-[180px] flex-1 basis-full md:basis-auto">
                  <strong className="text-[15px]">{s.name}</strong>
                  <small className="block font-normal wrap-anywhere text-xs text-muted">
                    {s.upstream_url}
                  </small>
                </div>
                <Badge>{s.server_kind}</Badge>
                <Badge tone={s.enabled ? "good" : "neutral"}>
                  {s.enabled ? "已启用" : "已停用"}
                </Badge>
                <span className="text-xs">
                  绑定 {s.bound_tasks?.length || 0} 个任务
                </span>
              </a>
            ))}
          {Array.isArray(query.data) && !query.data.length && (
            <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
              尚未配置媒体服务器
            </p>
          )}
        </Card>
      )}
    </>
  );
}
