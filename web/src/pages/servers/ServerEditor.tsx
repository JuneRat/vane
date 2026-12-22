import {
  Input,
  PasswordInput,
  Select,
  Textarea,
  Field,
  FieldGrid,
  Switch,
  HelpTip,
} from "../../components/ui/FormControls";
import { useState, type ReactNode } from "react";
import type { Server, Library } from "../../api";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { navigate } from "../../lib/router";
import { portValue } from "../../lib/forms";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { base, type Action, type Call } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { StickySaveBar } from "../../components/ui/StickySaveBar";
import { ArrowLeft, Plug, Plus, RefreshCw, Trash2 } from "lucide-react";

type Props = { peers: Server[]; setup?: boolean; call: Call; act: Action; onCreated?: (server: Server) => void };

const newServer: Server = {
  id: "",
  name: "",
  server_kind: "EMBY",
  upstream_url: "",
  route_host: null,
  resolver_host: null,
  resolver_allow_cidrs: [],
  listen_port: null,
  path_prefix_map: [{ container: "/media", host: "/media" }],
  enabled: true,
};

export function ServerEditor({
  server,
  peers,
  setup,
  call,
  act: after,
  onCreated,
  children,
}: { server?: Server; children?: ReactNode } & Props) {
  const fields = (s: Server) => ({
    name: s.name,
    server_kind: s.server_kind,
    upstream_url: s.upstream_url,
    route_host: s.route_host || "",
    resolver_host: s.resolver_host || "",
    resolver_cidrs: (s.resolver_allow_cidrs || []).join("\n"),
    listen_port: s.listen_port?.toString() || "",
    path_prefix_map: s.path_prefix_map,
    enabled: s.enabled,
  });
  const nas = usePollingQuery<{strict:boolean;ip:string|null;proxy_port:number}>(call, "/api/v1/settings/nas");
  const initial = fields(server || newServer);
  const draft = useDraftForm(initial),
    v = draft.value;
  const [key, setKey] = useState(""),
    [libraries, setLibraries] = useState<Library[]>([]),
    [reading, setReading] = useState(false);
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const conflict = v.enabled && v.resolver_host.trim() && peers.find(peer =>
    peer.id !== server?.id && peer.enabled && peer.resolver_host?.toLowerCase() === v.resolver_host.trim().toLowerCase());
  const singleZeroConfig = peers.filter(peer => peer.enabled && peer.id !== server?.id).length === 0;
  const defaultPort = !server && singleZeroConfig && !v.route_host.trim() ? nas.data?.proxy_port : undefined;
  const dirty = draft.dirty || key.length > 0;
  const keyGuard = useUnsavedChanges(key.length > 0);
  const endpoint = base + "/media-servers" + (server ? "/" + server.id : "");

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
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
      </div>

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
          const secret = key;
          void act(async () => {
            if (conflict) throw new Error("请先解决内部解析 Host 冲突");
            if (v.path_prefix_map.length === 0)
              throw new Error("请至少保留一条路径前缀映射（即使两端路径相同，也需填写如 /media → /media），否则 302 直链无法定位文件");
            const listenPort = portValue(v.listen_port) ?? defaultPort ?? null;
            if (!v.route_host.trim() && !listenPort) throw new Error("请填写访问域名或监听端口");
            if (setup && !server) {
              if (!nas.data) throw new Error("请先检查 NAS 地址设置");
              if (nas.data.strict && !singleZeroConfig && !v.resolver_host.trim() && !v.resolver_cidrs.trim()) throw new Error("请先设置内部解析 Host 或来源地址");
              await call("/api/v1/media-servers/test","POST",{server_kind:v.server_kind,upstream_url:v.upstream_url,api_key:secret});
            }
            const saved = await call<Server>(
              endpoint,
              server ? "PATCH" : "POST",
              {
                name: v.name,
                server_kind: v.server_kind,
                upstream_url: v.upstream_url,
                route_host: v.route_host.trim() || null,
                resolver_host: v.resolver_host || null,
                resolver_allow_cidrs: v.resolver_cidrs
                  .split(/[\s,]+/)
                  .filter(Boolean),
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
                  <HelpTip text="将 Emby/Jellyfin 看到的路径前缀（容器内路径或 NAS 原生路径）转换为 Vane 容器内路径。必填：即使两端相同，也须保留如 /media → /media，否则 302 直链无法定位文件。" />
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
                <p role="alert" className="text-xs text-warn">
                  至少需要一条路径映射（即使两端路径相同，也须填写如 /media → /media），否则 302 播放无法匹配同步目录。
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

            {conflict && <p role="alert" className="text-sm text-danger wrap-anywhere">内部解析 Host 已由「{conflict.name}」使用。请给两台服务器分配不同的解析域名，或使用可区分的来源网段。</p>}
            <details open={(nas.data?.strict && !singleZeroConfig) || undefined} className="rounded-xl border border-line bg-subtle/25 p-3.5">
              <summary className="cursor-pointer text-xs font-semibold text-ink">
                内部解析隔离 · {v.resolver_host || v.resolver_cidrs ? "已配置" : singleZeroConfig ? "单服务器默认自动放行" : "未配置"}
              </summary>
              <p className="mt-1.5 mb-3 text-xs text-muted">
                {nas.data?.strict
                  ? singleZeroConfig
                    ? "当前仅此一台媒体服务器，局域网私网访问默认自动放行，可直接留空保存。后续添加第二台服务器时再分别填写解析 Host 或来源网段。"
                    : "多服务器严格隔离已开启。请填写 STRM 内部地址的主机名或允许的来源网段。多个服务器不能共用同一个解析 Host，同时填写时两项都需匹配。"
                  : "请核对当前隔离模式。共享入口无法解析多目标 STRM。"}
              </p>
              <FieldGrid>
                <Field>
                  <span>内部解析 Host</span>
                  <Input
                    className="font-mono"
                    value={v.resolver_host}
                    onChange={(e) =>
                      draft.set({ ...v, resolver_host: e.target.value })
                    }
                  />
                </Field>
                <Field>
                  <span>内部解析来源 CIDR（每行或逗号分隔）</span>
                  <Textarea
                    className="font-mono text-xs"
                    value={v.resolver_cidrs}
                    onChange={(e) =>
                      draft.set({ ...v, resolver_cidrs: e.target.value })
                    }
                  />
                </Field>
              </FieldGrid>
            </details>

            <div className="flex justify-end border-t border-line pt-3">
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
}
