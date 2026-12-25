import {
  Input,
  PasswordInput,
  Select,
  Field,
  FieldGrid,
  Switch,
  HelpTip,
} from "../../components/ui/FormControls";
import { useState, type ReactNode } from "react";
import type { Server, Library } from "../../api";
import { jellyfinFirstScanHint } from "../../lib/mediaRefresh";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { Modal } from "../../components/ui/Modal";
import { href, navigate } from "../../lib/router";
import { portValue } from "../../lib/forms";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { base, type Action, type Call } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { toast } from "../../components/ui/Toast";
import { Button, ButtonLink } from "../../components/ui/Button";
import { StickySaveBar } from "../../components/ui/StickySaveBar";
import { ArrowLeft, Plug, Plus, RefreshCw, Trash2 } from "lucide-react";

type Props = { onCancel?: () => void; peers: Server[]; call: Call; act: Action; onCreated?: (server: Server) => void };

const newServer: Server = {
  id: "",
  name: "",
  server_kind: "EMBY",
  upstream_url: "",
  route_host: null,
  listen_port: null,
  path_prefix_map: [],
  enabled: true,
};

export function ServerEditor({
  server,
  peers,
  call,
  act: after,
  onCreated,
  onCancel,
  children,
}: { server?: Server; children?: ReactNode } & Props) {
  const fields = (s: Server) => ({
    name: s.name,
    server_kind: s.server_kind,
    upstream_url: s.upstream_url,
    route_host: s.route_host || "",
    listen_port: s.listen_port?.toString() || "",
    path_prefix_map: s.path_prefix_map,
    enabled: s.enabled,
  });
  const nas = usePollingQuery<{resolver_sources?:string[];proxy_port:number}>(call, "/api/v1/settings/nas");
  const initial = fields(server || newServer);
  const draft = useDraftForm(initial),
    v = draft.value;
  const [key, setKey] = useState(""),
    [libraries, setLibraries] = useState<Library[]>([]),
    [reading, setReading] = useState(false);
  const [saveError, setSaveError] = useState("");
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""), onCancel ? setSaveError : undefined);
  const singleZeroConfig = peers.filter(peer => peer.enabled && peer.id !== server?.id).length === 0;
  const defaultPort = !server && singleZeroConfig && !v.route_host.trim() ? nas.data?.proxy_port : undefined;
  const dirty = draft.dirty || key.length > 0;
  const keyGuard = useUnsavedChanges(key.length > 0);
  const endpoint = base + "/media-servers" + (server ? "/" + server.id : "");

  const content = (
    <div className="space-y-5">
      {!onCancel && <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2.5">
          <Button
            variant="ghost"
            size="icon"
            type="button"
            aria-label="返回服务器列表"
            onClick={() => navigate("media/servers")}
          >
            <ArrowLeft size={16} />
          </Button>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-lg font-semibold tracking-tight text-ink wrap-anywhere">
                {server ? server.name : "添加媒体服务器"}
              </h2>
              {server && (
                <>
                  <Badge tone="neutral">{server.server_kind}</Badge>
                  <Badge tone={server.enabled ? "good" : "neutral"} dot>
                    {server.enabled ? "已启用" : "已停用"}
                  </Badge>
                </>
              )}
            </div>
            {server && (
              <p className="font-mono text-xs text-muted wrap-anywhere">
                {server.upstream_url}
              </p>
            )}
          </div>
        </div>

        {server && (
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="secondary"
              size="sm"
              type="button"
              disabled={reading || busy || dirty}
              onClick={() => {
                setReading(true);
                void after(
                  () =>
                    call(endpoint + "/test", "POST").finally(() =>
                      setReading(false),
                    ),
                  "连接成功，API Key 有效",
                );
              }}
            >
              <Plug size={13} />
              测试连接
            </Button>
            <Button
              variant="secondary"
              size="sm"
              type="button"
              disabled={reading || busy || dirty}
              onClick={() => {
                setReading(true);
                void after(async () => {
                  try {
                    setLibraries(await call(endpoint + "/libraries"));
                  } finally {
                    setReading(false);
                  }
                }, "媒体库列表已读取");
              }}
            >
              <RefreshCw size={13} className={reading ? "animate-spin" : ""} />
              读取媒体库
            </Button>
          </div>
        )}
      </div>}

      {server?.enabled && <PlaybackEntry server={server} peers={peers} sources={nas.data?.resolver_sources} />}
      {libraries.length > 0 && (
        <Card title="已发现的媒体库" description="在「同步目录 → 输出与绑定」中选择这个实例和对应的媒体库">
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
            {libraries.map((l) => (
              <div
                key={l.id}
                className="flex items-center justify-between gap-2 rounded-lg border border-line bg-subtle/40 px-3 py-2 text-xs"
              >
                <span className="truncate font-medium text-ink">{l.name}</span>
                <code className="shrink-0 font-mono text-[11px] text-muted">{l.id}</code>
              </div>
            ))}
          </div>
        </Card>
      )}

      <form
        className="space-y-5"
        onSubmit={(e) => {
          e.preventDefault();
          setSaveError("");
          const secret = key;
          void act(async () => {
            const listenPort = portValue(v.listen_port) ?? defaultPort ?? null;
            if (!v.route_host.trim() && !listenPort) throw new Error("请填写访问域名或监听端口");
            const saved = await call<Server>(
              endpoint,
              server ? "PATCH" : "POST",
              {
                name: v.name,
                server_kind: v.server_kind,
                upstream_url: v.upstream_url,
                route_host: v.route_host.trim() || null,
                listen_port: listenPort,
                path_prefix_map: v.path_prefix_map,
                enabled: v.enabled,
                ...(secret ? { api_key: secret } : {}),
              },
            );
            draft.reset(fields(saved));
            setKey("");
            keyGuard.current = false;
            if (!server) onCreated?.(saved);
          }, "媒体服务器已保存");
        }}
      >
        <Card title="基本连接">
          <div className="space-y-4">
            <FieldGrid>
              <Field>
                <span>服务器名称</span>
                <Input
                  required
                  placeholder="例如：家庭 Jellyfin"
                  value={v.name}
                  onChange={(e) => draft.set({ ...v, name: e.target.value })}
                />
              </Field>
              <Field>
                <span>服务类型</span>
                <Select
                  aria-label="服务类型"
                  value={v.server_kind}
                  onChange={(e) =>
                    draft.set({ ...v, server_kind: e.target.value })
                  }
                >
                  <option value="EMBY">EMBY</option>
                  <option value="JELLYFIN">JELLYFIN</option>
                </Select>
              </Field>
              <Field>
                <span>上游地址</span>
                <Input
                  required
                  className="font-mono"
                  placeholder="http://emby:8096 或 http://10.0.0.10:8096"
                  value={v.upstream_url}
                  onChange={(e) =>
                    draft.set({ ...v, upstream_url: e.target.value })
                  }
                />
              </Field>
              <Field>
                <span>API Key</span>
                <PasswordInput
                  autoComplete="off"
                  required={!server}
                  value={key}
                  onChange={(e) => setKey(e.target.value)}
                  placeholder={server ? "留空沿用当前已加密密钥" : "粘贴服务端签发的 API Key"}
                />
              </Field>
            </FieldGrid>

            {!server && v.server_kind === "JELLYFIN" && (
              <p className="text-xs text-secondary">{jellyfinFirstScanHint}</p>
            )}
            <p className="text-xs text-secondary">请到 Jellyfin 或 Emby 控制台的 API 密钥页面创建密钥。上游地址填写原媒体服务器地址。遇到 401 时请核对服务器和密钥，填写新密钥后可测试当前草稿。{server && "留空时，顶部测试按钮只检查已保存的配置。"}</p>
            <Button type="button" variant="secondary" disabled={busy || reading || !v.upstream_url || !key} onClick={() => void act(async () => {
              setLibraries([]);
              const items = await call<Library[]>("/api/v1/media-servers/test","POST",{server_kind:v.server_kind,upstream_url:v.upstream_url,api_key:key});
              setLibraries(items);
              return `认证成功，读取到 ${items.length} 个媒体库。还需验证客户端试播。`;
            }, "")}>测试连接并读取媒体库</Button>
            <div className="rounded-xl border border-line bg-subtle/25 p-3">
              <Switch
                checked={v.enabled}
                onChange={(enabled) => draft.set({ ...v, enabled })}
                label="启用此媒体服务器代理"
                description="停用后不再匹配该实例的播放代理与自动刷库"
              />
            </div>
          </div>
        </Card>

        <Card title="播放入口" description="客户端通过这里连接 Vane。域名和端口至少填写一项。同时配置时优先匹配域名。">
          <div className="space-y-4">
            <FieldGrid>
              <Field>
                <span>访问域名（Host）</span>
                <Input
                  className="font-mono"
                  placeholder="例如：emby.local"
                  value={v.route_host}
                  onChange={(e) =>
                    draft.set({ ...v, route_host: e.target.value })
                  }
                />
              </Field>
              <Field>
                <span>监听端口</span>
                <Input
                  inputMode="numeric"
                  className="font-mono"
                  placeholder={!server && singleZeroConfig ? `默认 ${nas.data?.proxy_port ?? 10033}（留空自动使用）` : `默认 ${nas.data?.proxy_port ?? 10033}`}
                  value={v.listen_port}
                  onChange={(e) =>
                    draft.set({ ...v, listen_port: e.target.value })
                  }
                />
              </Field>
            </FieldGrid>

            <div className="space-y-2.5 border-t border-line pt-4">
              <div className="flex items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-ink">
                  路径前缀映射
                  <HelpTip text="将 Emby/Jellyfin 看到的路径前缀（容器内路径或 NAS 原生路径）转换为 Vane 容器内路径。路径一致可留空。发现与预热使用此映射。" />
                </span>
                <Button
                  variant="secondary"
                  size="sm"
                  type="button"
                  onClick={() =>
                    draft.set({
                      ...v,
                      path_prefix_map: [
                        ...v.path_prefix_map,
                        { container: "", host: "" },
                      ],
                    })
                  }
                >
                  <Plus size={12} />
                  添加映射
                </Button>
              </div>
              {v.path_prefix_map.length === 0 && (
                <p className="text-xs text-muted">
                  路径一致可留空。在「设置 → NAS 地址」中允许媒体服务器访问内部解析入口。
                </p>
              )}
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs text-muted">常用预设：</span>
                <Button type="button" variant="secondary" size="sm"
                  onClick={() => draft.set({ ...v, path_prefix_map: [{ container: "/media", host: "/media" }] })}>
                  填入 /media → /media
                </Button>
                <Button type="button" variant="secondary" size="sm"
                  onClick={() => draft.set({ ...v, path_prefix_map: [{ container: "/media/vane", host: "/media" }] })}>
                  填入 /media/vane → /media
                </Button>
              </div>
              {v.path_prefix_map.length > 0 && (
                <p className="text-xs text-muted">
                  请确认两端路径指向宿主机上的同一份 STRM 目录（原生非 Docker 安装可填如 /volume1/media → /media）。
                </p>
              )}
              {v.path_prefix_map.map((m, i) => (
                <div
                  className="grid grid-cols-1 items-end gap-2.5 rounded-lg border border-line bg-subtle/25 p-3 md:grid-cols-[1fr_1fr_auto]"
                  key={i}
                >
                  {(["container", "host"] as const).map((k) => (
                    <Field key={k}>
                      <span>{k === "container" ? "媒体服务容器路径" : "Vane 本地路径"}</span>
                      <Input
                        required
                        className="font-mono"
                        placeholder={k === "container" ? "/media" : "/media"}
                        value={m[k]}
                        onChange={(e) =>
                          draft.set({
                            ...v,
                            path_prefix_map: v.path_prefix_map.map((x, j) =>
                              j === i ? { ...x, [k]: e.target.value } : x,
                            ),
                          })
                        }
                      />
                    </Field>
                  ))}
                  <Button
                    variant="ghost"
                    size="icon"
                    type="button"
                    aria-label="移除路径映射"
                    onClick={() =>
                      draft.set({
                        ...v,
                        path_prefix_map: v.path_prefix_map.filter(
                          (_, j) => j !== i,
                        ),
                      })
                    }
                  >
                    <Trash2 size={14} />
                  </Button>
                </div>
              ))}
            </div>

            <div className="flex justify-end border-t border-line pt-3">
              {saveError && <p role="alert" className="text-sm text-danger wrap-anywhere">{saveError}</p>}
              <Button loading={busy} disabled={!!server && !dirty}>
                保存服务器
              </Button>
            </div>
          </div>
        </Card>

        <StickySaveBar
          dirty={dirty}
          busy={busy}
          onReset={() => {
            draft.reset(initial);
            setKey("");
            keyGuard.current = false;
          }}
          saveLabel="保存服务器"
        />
      </form>

      {children}

      {server && (
        <Card
          title="危险操作"
          description={`删除媒体服务器将移除其与 ${server.bound_tasks?.length || 0} 个同步任务的绑定关系，不影响实际媒体文件。`}
        >
          <Button
            variant="danger"
            disabled={busy}
            onClick={async () => {
              if (
                await confirmAction(
                  `删除媒体服务器 ${server.name}？当前绑定 ${server.bound_tasks?.length || 0} 个同步任务，删除会移除这些绑定。`,
                )
              )
                void act(async () => {
                  await call(endpoint, "DELETE");
                  draft.reset(v);
                  keyGuard.current = false;
                  setKey("");
                  navigate("media/servers");
                }, "已删除服务器");
            }}
          >
            删除服务器
          </Button>
        </Card>
      )}
    </div>
  );
  if (!onCancel) return content;
  return <Modal title="添加媒体服务器" size="lg" onClose={async () => {
    if (!busy && (!dirty || await confirmAction("放弃尚未保存的服务器设置？"))) onCancel();
  }}>{content}</Modal>;
}

function PlaybackEntry({ server, peers, sources }: { server: Server; peers: Server[]; sources?: string[] }) {
  const host = server.route_host || window.location.hostname;
  const shadowed = !server.route_host && peers.some(s => s.enabled && s.route_host === host);
  const port = server.listen_port;
  const url = !shadowed && port ? `http://${host}:${port}` : null;
  const task = server.bound_tasks?.[0];
  return <Card title="客户端播放地址" description="在手机或电视上添加此服务器，用原媒体服务器账号登录。试播时核对画面、声音、拖动和续播。使用反向代理或修改过端口映射时，请改用实际对外地址。">
    <div className="flex flex-wrap items-center gap-2 text-sm">
      {url ? <>
        <code className="select-all wrap-anywhere">{url}</code>
        <Button size="sm" variant="secondary" type="button" onClick={async () => {
          try { await navigator.clipboard.writeText(url); toast("已复制播放入口"); }
          catch { toast("请选中地址手动复制。", true); }
        }}>复制播放入口</Button>
      </> : <span className="text-muted">{shadowed ? "当前域名已指向其他服务器，请核对播放域名。" : "请使用反向代理对外提供的域名和端口。"}</span>}
      {task && <ButtonLink size="sm" variant="ghost" href={href("settings/diagnostics", {task_id:task,media_server_id:server.id})}>检查播放连接</ButtonLink>}
    </div>
    {sources?.length === 0 && <p className="mt-2 text-xs text-warn">内部取源仅允许本机回环。跨容器或跨设备访问时，请在<a href={href("settings/nas")}>NAS 地址</a>中允许媒体服务器的直连 IP。</p>}
  </Card>;
}
