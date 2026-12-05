import {
  Input,
  Select,
  Textarea,
  Field,
  FieldGrid,
} from "../../components/ui/FormControls";
import { useState, type ReactNode } from "react";
import type { Server, Library } from "../../api";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { navigate } from "../../lib/router";
import { portValue } from "../../lib/forms";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { base, type Action, type Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
type Props = { call: Call; act: Action; onCreated?: (server: Server) => void };
const newServer: Server = {
  id: "",
  name: "",
  server_kind: "EMBY",
  upstream_url: "",
  route_host: null,
  resolver_host: null,
  resolver_allow_cidrs: [],
  listen_port: null,
  path_prefix_map: [],
  enabled: true,
};
export function ServerEditor({
  server,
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
  const draft = useDraftForm(fields(server || newServer)),
    v = draft.value;
  const [key, setKey] = useState(""),
    [libraries, setLibraries] = useState<Library[]>([]),
    [reading, setReading] = useState(false);
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const dirty = draft.dirty || key.length > 0;
  const keyGuard = useUnsavedChanges(key.length > 0);
  const endpoint = base + "/media-servers" + (server ? "/" + server.id : "");
  const text = (
    k:
      | "name"
      | "upstream_url"
      | "route_host"
      | "resolver_host"
      | "resolver_cidrs"
      | "listen_port",
    label: string,
    required = false,
    placeholder?: string,
  ) => (
    <Field>
      {label}
      <Input
        type="text"
        inputMode={k === "listen_port" ? "numeric" : undefined}
        required={required}
        placeholder={placeholder}
        value={v[k]}
        onChange={(e) => draft.set({ ...v, [k]: e.target.value })}
      />
    </Field>
  );
  return (
    <>
      <form
        className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
        onSubmit={(e) => {
          e.preventDefault();
          const secret = key;
          void act(async () => {
            const listenPort = portValue(v.listen_port);
            const saved = await call<Server>(
              endpoint,
              server ? "PATCH" : "POST",
              {
                name: v.name,
                server_kind: v.server_kind,
                upstream_url: v.upstream_url,
                route_host: v.route_host || null,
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
          <FieldGrid>
            {text("name", "名称", true)}
            <Field>
              服务类型
              <Select
                value={v.server_kind}
                onChange={(e) =>
                  draft.set({ ...v, server_kind: e.target.value })
                }
              >
                <option>EMBY</option>
                <option>JELLYFIN</option>
              </Select>
            </Field>
            {text("upstream_url", "上游地址", true, "http://127.0.0.1:8096")}
            <Field>
              API Key
              <Input
                type="password"
                autoComplete="off"
                required={!server}
                value={key}
                onChange={(e) => setKey(e.target.value)}
                placeholder={server ? "留空沿用当前密钥" : ""}
              />
            </Field>
          </FieldGrid>
          <Field inline>
            <Input
              type="checkbox"
              checked={v.enabled}
              onChange={(e) => draft.set({ ...v, enabled: e.target.checked })}
            />
            启用
          </Field>
          {server && (
            <div className="my-3 flex flex-wrap items-center gap-2.5">
              <Button
                variant="secondary"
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
                测试连接
              </Button>
              <Button
                variant="secondary"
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
                  }, "媒体库已读取");
                }}
              >
                读取媒体库
              </Button>
            </div>
          )}
          {server && dirty && (
            <p className="text-xs text-muted">请先保存修改，再测试连接或读取媒体库。</p>
          )}
          {libraries.map((l) => (
            <p className="my-2.5 wrap-anywhere text-muted" key={l.id}>
              {l.name}{" "}
              <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                {l.id}
              </code>
            </p>
          ))}
        </Card>
        <Card title="代理路由与路径映射">
          <FieldGrid>
            {text("route_host", "路由 Host", false, "media.example.com")}
            {text("listen_port", "监听端口", false, "18096")}
          </FieldGrid>
          <p className="text-xs text-muted">路由 Host 填客户端访问的域名；监听端口填 Vane 的播放入口端口，至少配置一项。路径映射从媒体服务器看到的容器路径，转换为 Vane 可访问的本地路径。</p>
          {v.path_prefix_map.map((m, i) => (
            <div
              className="my-3 flex flex-wrap items-start gap-2.5 md:items-center"
              key={i}
            >
              {(["container", "host"] as const).map((k) => (
                <Field
                  className="min-w-[130px] flex-1 basis-full md:basis-auto"
                  key={k}
                >
                  {k === "container" ? "容器路径" : "Vane 路径"}
                  <Input
                    required
                    placeholder={k === "container" ? "/media" : "/data/media"}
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
                type="button"
                onClick={() =>
                  draft.set({
                    ...v,
                    path_prefix_map: v.path_prefix_map.filter(
                      (_, j) => j !== i,
                    ),
                  })
                }
              >
                移除
              </Button>
            </div>
          ))}
          <Button
            variant="secondary"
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
            添加映射
          </Button>
        </Card>
        <Card>
          <details className="my-3.5">
            <summary className="cursor-pointer py-2 font-semibold text-ink focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent">
              严格隔离（可选）
            </summary>
            <p className="my-2.5 wrap-anywhere text-muted text-xs">
              同时配置 Host 和 CIDR 时必须都匹配。共享模式保持原有访问规则。
            </p>
            <FieldGrid>
              {text("resolver_host", "内部解析 Host")}
              <Field>
                内部解析来源 CIDR
                <Textarea
                  value={v.resolver_cidrs}
                  onChange={(e) =>
                    draft.set({ ...v, resolver_cidrs: e.target.value })
                  }
                />
              </Field>
            </FieldGrid>
          </details>
        </Card>
        <Button loading={busy}>保存服务器</Button>
        {dirty && (
          <small className="block font-normal wrap-anywhere text-xs text-muted">
            有未保存的修改
          </small>
        )}
      </form>
      {children}
      {server && (
        <div className="my-[22px] rounded-[10px] border border-danger p-5">
          <Button
            variant="danger"
            disabled={busy}
            onClick={async () => {
              if (await confirmAction(`删除媒体服务器 ${server.name}？当前绑定 ${server.bound_tasks?.length || 0} 个同步任务，删除会移除这些绑定。`))
                void act(async () => {
                  await call(endpoint, "DELETE");
                  draft.reset(v);
                  keyGuard.current = false;
                  setKey("");
                  navigate("servers");
                }, "已删除服务器");
            }}
          >
            删除服务器
          </Button>
        </div>
      )}
    </>
  );
}
