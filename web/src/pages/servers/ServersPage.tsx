import { PlaybackAddress } from "../../components/domain/PlaybackAddress";
import { Button } from "../../components/ui/Button";
import { useConsole, usePageAction } from "../../lib/console";
import { href, navigate, useRoute } from "../../lib/router";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { ServerEditor } from "./ServerEditor";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { EmptyState } from "../../components/ui/EmptyState";
import type { Server, Task } from "../../api";
import { PlaybackStats } from "../../components/domain/PlaybackStats";
import { AlertTriangle, ArrowUpRight, Globe, Plus, Server as ServerIcon } from "lucide-react";

function EffectiveRoutingPreview({ servers }: { servers: Server[] }) {
  const active = servers.filter((s) => s.enabled);
  if (!active.length) return null;

  const hostRoutes = active.filter((s) => !!s.route_host);
  const portFallbacks = active.filter((s) => !s.route_host && s.listen_port);
  const shadows =
    hostRoutes.length > 0 && portFallbacks.length > 0
      ? hostRoutes.map((h) => ({
          host: h.route_host!,
          hostServer: h.name,
          fallbacks: portFallbacks.map((p) => `${p.name}(:${p.listen_port})`),
        }))
      : [];

  return (
    <Card
      title="生效代理路由预览"
      description="按 Vane 真实匹配顺序展示：先精确匹配 Host，未命中才回退到同端口兜底"
    >
      <div className="space-y-3">
        {active.map(s => <div key={s.id} className="flex flex-wrap items-center gap-3 border-b border-line pb-3 text-sm">
          <strong className="wrap-anywhere">{s.name}</strong>
          <PlaybackAddress server={s} peers={servers} />
          <a href={href("settings/diagnostics",{media_server_id:s.id,task_id:s.bound_tasks?.[0] || ""})}>链路自检</a>
        </div>)}
        <p className="text-xs text-muted">反向代理或端口映射请使用实际对外地址。自检后仍需用客户端试播。</p>
        <div className="grid grid-cols-1 gap-2 md:grid-cols-2">
          {hostRoutes.map((s) => (
            <div
              key={s.id}
              className="flex items-center justify-between gap-2 rounded-lg border border-line bg-subtle/35 px-3 py-2 text-xs"
            >
              <div className="flex min-w-0 items-center gap-2">
                <Badge tone="accent">1. Host 优先</Badge>
                <code className="truncate font-mono font-medium text-ink">
                  {s.route_host}
                  {s.listen_port ? `:${s.listen_port}` : ":*"}
                </code>
              </div>
              <span className="shrink-0 text-secondary">→ {s.name}</span>
            </div>
          ))}
          {portFallbacks.map((s) => (
            <div
              key={s.id}
              className="flex items-center justify-between gap-2 rounded-lg border border-line bg-subtle/35 px-3 py-2 text-xs"
            >
              <div className="flex min-w-0 items-center gap-2">
                <Badge tone="neutral">2. 端口兜底</Badge>
                <code className="truncate font-mono font-medium text-ink">
                  *:{s.listen_port}
                </code>
              </div>
              <span className="shrink-0 text-secondary">→ {s.name}</span>
            </div>
          ))}
        </div>

        {shadows.length > 0 && (
          <div className="flex items-start gap-2 rounded-lg border border-warn-line bg-warn-soft px-3 py-2.5 text-xs text-warn">
            <AlertTriangle size={14} className="mt-0.5 shrink-0" />
            <div className="min-w-0 space-y-0.5">
              <p className="font-medium">存在 Host 优先命中覆盖端口兜底</p>
              {shadows.map((item) => (
                <p key={item.host} className="wrap-anywhere">
                  访问 <code className="font-mono font-semibold">{item.host}</code> 会优先路由到{" "}
                  <strong>{item.hostServer}</strong>，不会进入兜底实例 {item.fallbacks.join(" / ")}。如需区分，请使用不同域名或独立端口。
                </p>
              ))}
            </div>
          </div>
        )}
      </div>
    </Card>
  );
}

export function ServersPage({ serverId }: { serverId?: string }) {
  const { call, seconds } = useConsole();
  const creating = serverId === "new";
  const { query: params } = useRoute();
  const returnTask = params.get("task_id");
  const query = usePollingQuery<Server[] | Server>(
    call,
    "/api/v1/media-servers" + (serverId && !creating ? "/" + serverId : ""),
    seconds,
  );
  const { act } = usePageAction(query.reload);
  const tasks = usePollingQuery<Task[]>(
    call,
    serverId && !creating ? "/api/v1/sync-tasks" : null,
    seconds,
  );
  const peers = usePollingQuery<Server[]>(
    call,
    serverId && !creating ? "/api/v1/media-servers" : null,
    seconds,
  );
  const server =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  const list = Array.isArray(query.data) ? query.data : [];

  return (
    <div className="space-y-5">
      {query.error && (
        <p
          role="alert"
          className="rounded-lg border border-warn-line bg-warn-soft px-3.5 py-2.5 text-xs text-warn"
        >
          数据可能过期：{query.error}
        </p>
      )}

      {peers.error && <p role="alert">无法更新其他服务器信息，播放路由冲突检查可能不完整。请刷新数据。</p>}
      {serverId ? (
        creating || server ? (
          <ServerEditor
            peers={peers.data ?? list}
            key={serverId}
            server={server}
            call={call}
            act={act}
            onCreated={(saved) => {
              if (returnTask && /^[a-zA-Z0-9_-]+$/.test(returnTask)) navigate(`tasks/${returnTask}/media`);
              else navigate(`media/servers/${saved.id}`);
            }}
          >
            {server && (
              <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
                <Card title="已绑定的同步目录" flush>
                  {tasks.error && (
                    <p role="alert" className="px-4 py-3 text-xs text-warn">
                      任务名称读取失败：{tasks.error}
                    </p>
                  )}
                  {server.bound_tasks?.length ? (
                    <ul className="divide-y divide-line">
                      {server.bound_tasks.map((id) => (
                        <li key={id}>
                          <a
                            href={href(`tasks/${id}/media`)}
                            className="flex items-center justify-between gap-2 px-4 py-3 text-[13px] font-medium text-ink transition-colors hover:bg-subtle/60 hover:text-accent hover:no-underline"
                          >
                            <span className="truncate">
                              {tasks.data?.find((t) => t.id === id)?.name || id}
                            </span>
                            <ArrowUpRight size={13} className="shrink-0 text-muted" />
                          </a>
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="px-4 py-6 text-center text-xs text-muted">
                      如需自动刷库，请在<a href={href("tasks")}>同步目录</a>的「输出与绑定」中选择此服务器。
                    </p>
                  )}
                </Card>
                <PlaybackStats
                  call={call}
                  seconds={seconds}
                  serverId={server.id}
                  tasks={tasks.data}
                  servers={[server]}
                  title="本实例播放分流"
                />
              </div>
            )}
          </ServerEditor>
        ) : (
          <p className="py-6 text-xs text-muted">正在读取媒体服务器详情…</p>
        )
      ) : (
        <>
          <EffectiveRoutingPreview servers={list} />

          <Card
            flush
            title="媒体服务器实例"
            description="连接 Emby 或 Jellyfin，设置客户端访问地址和媒体目录。"
            actions={list.length > 0 &&
              <Button onClick={() => navigate("media/servers/new")}>
                <Plus size={14} />
                添加服务器
              </Button>
            }
          >
            {list.length === 0 ? (
              <EmptyState
                icon={ServerIcon}
                title="尚未配置媒体服务器"
                description="填写 Jellyfin 或 Emby 原地址和 API Key，先测试连接并读取媒体库，再保存。"
                action={
                  <Button onClick={() => navigate("media/servers/new")}>
                    <Plus size={14} />
                    添加媒体服务器
                  </Button>
                }
              />
            ) : (
              <div className="divide-y divide-line">
                {list.map((s) => (
                  <a
                    key={s.id}
                    href={href(`media/servers/${s.id}`)}
                    className="group flex flex-col gap-2.5 px-4 py-4 text-ink transition-colors hover:bg-subtle/50 hover:no-underline md:flex-row md:items-center md:justify-between md:px-5"
                  >
                    <div className="min-w-0 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <strong className="text-[15px] font-semibold group-hover:text-accent">
                          {s.name}
                        </strong>
                        <Badge tone="neutral">{s.server_kind}</Badge>
                        <Badge tone={s.enabled ? "good" : "neutral"} dot>
                          {s.enabled ? "已启用" : "已停用"}
                        </Badge>
                      </div>
                      <div className="flex flex-wrap items-center gap-3 font-mono text-xs text-muted">
                        <span>上游 {s.upstream_url}</span>
                        <span className="inline-flex items-center gap-1">
                          <Globe size={11} />
                          {s.route_host
                            ? `Host ${s.route_host}`
                            : s.listen_port
                              ? `端口 :${s.listen_port} 兜底`
                              : "未设路由"}
                          {s.route_host && s.listen_port ? ` · :${s.listen_port}` : ""}
                        </span>
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-3 text-xs text-muted">
                      <span>绑定 {s.bound_tasks?.length || 0} 个任务</span>
                      <ArrowUpRight size={14} className="opacity-50 group-hover:opacity-100" />
                    </div>
                  </a>
                ))}
              </div>
            )}
          </Card>
        </>
      )}
    </div>
  );
}
