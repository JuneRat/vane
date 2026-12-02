import { useState, useEffect, useRef } from "react";
import QRCode from "qrcode";
import { Prewarm } from "./prewarm";
import {
  ApiError,
  base,
  date,
  client,
  type Account,
  type Action,
  type Binding,
  type Call,
  type Library,
  type Server,
  type Task,
} from "./api";
type Props = { call: Call; act: Action; onCreated?: () => void };
export function AccountEditor({
  account,
  call,
  act,
}: { account: Account } & Props) {
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        const f = new FormData(e.currentTarget);
        void act(
          () =>
            call(base + "/accounts/" + account.id, "PATCH", {
              ip_scope: f.get("scope"),
              ...Object.fromEntries(
                Object.keys(account.limits).map((k) => [k, Number(f.get(k))]),
              ),
            }),
          "账号设置已保存",
        );
      }}
    >
      <div className="fields">
        {Object.entries(account.limits).map(([key, v]) => (
          <label key={key}>
            {key}
            <input
              required
              name={key}
              type="number"
              step="any"
              defaultValue={v}
            />
          </label>
        ))}
        <label>
          缓存 IP 作用域
          <select name="scope" defaultValue={account.ip_scope}>
            {["GLOBAL", "IP_FAMILY", "CLIENT_IP"].map((v) => (
              <option key={v}>{v}</option>
            ))}
          </select>
        </label>
      </div>
      <button>保存设置</button>
    </form>
  );
}
type Session = {
  session_id: string;
  expires_at: string;
  qrcode_content?: string;
  state?: string;
  error?: string;
};
export function Authorize({
  account,
  call,
  act,
  onCreated,
}: { account?: Account } & Props) {
  const [session, set] = useState<Session | null>(null),
    [error, report] = useState("");
  const canvas = useRef<HTMLCanvasElement>(null);
  const id = session?.session_id,
    qr = session?.qrcode_content,
    state = session?.state,
    expires = session?.expires_at;
  useEffect(() => {
    if (canvas.current && qr)
      void QRCode.toCanvas(canvas.current, qr, { width: 200 }).catch(() =>
        report("二维码生成失败"),
      );
  }, [qr]);
  useEffect(() => {
    if (
      !id ||
      !expires ||
      ["exchanged", "expired", "failed"].includes(state || "")
    )
      return;
    const deadline = Date.parse(expires);
    let active = true,
      delay = 2000;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const next = await call<Session>(base + "/accounts/115/poll", "POST", {
          session_id: id,
        });
        if (!active) return;
        report("");
        delay = 2000;
        set(next);
        if (next.state === "exchanged") {
          await act(async () => {
            onCreated?.();
          }, "115 授权成功");
          return;
        }
        if (next.state === "failed" || next.state === "expired") return;
        timer = setTimeout(poll, 2000);
      } catch (e) {
        if (!active) return;
        if (
          (e instanceof ApiError &&
            e.status < 500 &&
            ![408, 429].includes(e.status)) ||
          Date.now() >= deadline
        ) {
          report(String(e));
          set(
            (old) =>
              old && {
                ...old,
                state: Date.now() >= deadline ? "expired" : "failed",
                qrcode_content: undefined,
              },
          );
          return;
        }
        report("轮询暂时中断，正在重试…");
        delay = Math.min(delay * 2, 12000);
        timer = setTimeout(
          poll,
          Math.min(delay, Math.max(0, deadline - Date.now())),
        );
      }
    }
    timer = setTimeout(poll, 2000);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [id, state, expires, call, act, onCreated]);
  return (
    <section>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          const name = new FormData(e.currentTarget).get("name");
          void act(async () => {
            report("");
            set(
              await call<Session>(base + "/accounts/115/device-code", "POST", {
                account_name: name,
                target_account_id: account?.id,
              }),
            );
          }, "请使用 115 扫码确认");
        }}
      >
        <label>
          授权账号名称
          <input name="name" required defaultValue={account?.name} />
        </label>
        <button>{account ? "重新授权" : "生成授权二维码"}</button>
      </form>
      {qr && <canvas aria-label="115 授权二维码" ref={canvas} />}{" "}
      {session && (
        <p role="status">
          {session.state || "等待扫码"} {session.error}
        </p>
      )}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}
export function ServerEditor({
  server,
  call,
  act,
  onCreated,
}: { server?: Server } & Props) {
  const [maps, setMaps] = useState(server?.path_prefix_map || []),
    [libraries, setLibs] = useState<Library[]>([]);
  const endpoint = base + "/media-servers" + (server ? "/" + server.id : "");
  return (
    <>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          const f = new FormData(e.currentTarget);
          const key = String(f.get("key") || "");
          const body = {
            name: f.get("name"),
            server_kind: f.get("kind"),
            upstream_url: f.get("url"),
            route_host: f.get("host") || null,
            resolver_host: f.get("resolver_host") || null,
            resolver_allow_cidrs: String(f.get("resolver_cidrs") || "").split(/[\s,]+/).filter(Boolean),
            listen_port: f.get("port") ? Number(f.get("port")) : null,
            enabled: f.has("enabled"),
            path_prefix_map: maps,
            ...(key ? { api_key: key } : {}),
          };
          void act(async () => {
            await call(endpoint, server ? "PATCH" : "POST", body);
            if (!server) onCreated?.();
          }, "媒体服务器已保存");
        }}
      >
        <div className="fields">
          <label>
            名称
            <input required name="name" defaultValue={server?.name} />
          </label>
          <label>
            服务类型
            <select name="kind" defaultValue={server?.server_kind}>
              <option>EMBY</option>
              <option>JELLYFIN</option>
            </select>
          </label>
          <label>
            上游地址
            <input
              name="url"
              type="url"
              required
              defaultValue={server?.upstream_url}
            />
          </label>
          <label>
            API Key
            <input
              autoComplete="off"
              type="password"
              name="key"
              required={!server}
              placeholder={server ? "留空沿用当前密钥" : ""}
            />
          </label>
          <label>
            路由 Host
            <input name="host" defaultValue={server?.route_host || ""} />
          </label>
          <label>
            内部解析 Host
            <input name="resolver_host" defaultValue={server?.resolver_host || ""} placeholder="emby.internal（无端口）" />
          </label>
          <label>
            内部解析来源 CIDR
            <textarea name="resolver_cidrs" defaultValue={(server?.resolver_allow_cidrs || []).join("\n")} placeholder="172.20.0.10/32，IPv6 可用；每行一个" />
          </label>
          <label>
            监听端口
            <input
              type="number"
              min="1"
              max="65535"
              name="port"
              defaultValue={server?.listen_port || ""}
            />
          </label>
        </div>
        <label className="check">
          <input
            type="checkbox"
            name="enabled"
            defaultChecked={server?.enabled ?? true}
          />
          启用
        </label>
        <p>严格隔离模式按内部 Host 或唯一来源 CIDR 限定实例。Host 和 CIDR 同时配置时必须都匹配；重叠 CIDR 无 Host 区分时会拒绝解析。共享模式保持原有访问规则。</p>
        <h4>路径映射</h4>
        {maps.map((m, i) => (
          <div className="line" key={i}>
            {(["container", "host"] as const).map((k) => (
              <label key={k}>
                {k === "container" ? "容器路径" : "Vane 路径"}
                <input
                  required
                  value={m[k]}
                  onChange={(e) =>
                    setMaps(
                      maps.map((v, j) =>
                        i === j ? { ...v, [k]: e.target.value } : v,
                      ),
                    )
                  }
                />
              </label>
            ))}
            <button
              type="button"
              className="quiet"
              onClick={() => setMaps(maps.filter((_, j) => j !== i))}
            >
              移除
            </button>
          </div>
        ))}
        <div className="actions">
          <button
            className="quiet"
            type="button"
            onClick={() => setMaps([...maps, { container: "", host: "" }])}
          >
            添加映射
          </button>
          <button>保存服务器</button>
        </div>
      </form>
      {server && (
        <div className="actions">
          <button
            className="quiet"
            onClick={() =>
              void act(
                () => call(endpoint + "/test", "POST"),
                "连接成功，API Key 有效",
              )
            }
          >
            测试连接
          </button>
          <button
            className="quiet"
            onClick={() =>
              void act(
                async () => setLibs(await call(endpoint + "/libraries")),
                "媒体库已读取",
              )
            }
          >
            读取媒体库
          </button>
          <button
            className="danger"
            onClick={() => {
              if (confirm("删除媒体服务器 " + server.name + "？"))
                void act(() => call(endpoint, "DELETE"), "已删除服务器");
            }}
          >
            删除服务器
          </button>
        </div>
      )}
      {libraries.map((l) => (
        <p key={l.id}>
          {l.name} <code>{l.id}</code>
        </p>
      ))}
    </>
  );
}
export function TaskEditor({
  task,
  accounts,
  servers,
  call,
  act,
  signal,
  onCreated,
}: {
  task?: Task;
  accounts: Account[];
  servers: Server[];
  signal: AbortSignal;
} & Props) {
  const endpoint = base + "/sync-tasks" + (task ? "/" + task.id : "");
  const [bindings, setBindings] = useState<Binding[] | null>(null),
    [catalog, setCatalog] = useState<Record<string, Library[]>>({});
  const [conflicts, setConflicts] = useState<
      { id: string; status: string; remote_rel_path: string }[]
    >([]),
    [after, setAfter] = useState<string | null>(null);
  const [bindingError, setError] = useState("");
  useEffect(() => {
    let valid = true;
    if (endpoint !== base + "/sync-tasks")
      call<Binding[]>(endpoint + "/servers")
        .then((v) => {
          if (valid) setBindings(v);
        })
        .catch((e) => {
          if (valid) setError(String(e));
        });
    return () => {
      valid = false;
    };
  }, [endpoint, call]);
  async function page(cursor: string | null) {
    const v = await call<{ items: typeof conflicts; next: string | null }>(
      endpoint + "/conflicts" + (cursor ? "?after=" + cursor : ""),
    );
    setConflicts((old) => (cursor ? [...old, ...v.items] : v.items));
    setAfter(v.next);
  }
  return (
    <>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          const f = new FormData(e.currentTarget);
          const body = {
            name: f.get("name"),
            enabled: f.has("enabled"),
            cron_expr: f.get("full") || null,
            incremental_cron_expr: f.get("inc") || null,
            ...(task
              ? {}
              : {
                  account_id: f.get("account"),
                  remote_root_path: f.get("remote"),
                  remote_root_id: f.get("rid"),
                  local_root: f.get("local"),
                }),
          };
          void act(async () => {
            await call(endpoint, task ? "PATCH" : "POST", body);
            if (!task) onCreated?.();
          }, "任务已保存");
        }}
      >
        <div className="fields">
          <label>
            任务名称
            <input name="name" required defaultValue={task?.name} />
          </label>
          {!task && (
            <>
              <label>
                账号
                <select required name="account">
                  {accounts.map((a) => (
                    <option value={a.id} key={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                远端根目录 ID
                <input required name="rid" defaultValue="0" />
              </label>
              <label>
                远端根路径
                <input required name="remote" defaultValue="/" />
              </label>
              <label>
                本地媒体目录
                <input required name="local" placeholder="/media/Movies" />
              </label>
            </>
          )}
          <label>
            全量 Cron · UTC
            <input name="full" defaultValue={task?.cron_expr || ""} />
          </label>
          <label>
            增量 Cron · UTC
            <input
              name="inc"
              defaultValue={task?.incremental_cron_expr || ""}
            />
          </label>
        </div>
        <label className="check">
          <input
            type="checkbox"
            name="enabled"
            defaultChecked={task?.enabled ?? true}
          />
          启用
        </label>
        {task && (
          <p>
            远端根目录 <code>{task.remote_root_path}</code> · ID{" "}
            <code>{task.remote_root_id}</code>
            <br />
            本地根目录 <code>{task.local_root}</code>
          </p>
        )}
        <button>保存任务</button>
      </form>
      {task && (
        <>
          <Prewarm taskId={task.id} call={call} act={act} />
          <p>
            增量水印 <code>{date(task.incremental_watermark)}</code>
          </p>
          <div className="actions">
            {["FULL", "INCREMENTAL"].map((mode) => (
              <button
                className="quiet"
                key={mode}
                onClick={() =>
                  void act(
                    () => call(endpoint + "/run", "POST", { mode }),
                    "运行请求已受理",
                  )
                }
              >
                {mode === "FULL" ? "运行全量" : "运行增量"}
              </button>
            ))}
            <button
              className="quiet"
              onClick={() => void act(() => page(null), "冲突列表已读取")}
            >
              查询冲突
            </button>
          </div>
          {conflicts.map((c) => (
            <p key={c.id}>
              {c.status} · {c.remote_rel_path}
            </p>
          ))}
          {after && (
            <button onClick={() => void act(() => page(after), "下一页已读取")}>
              更多冲突
            </button>
          )}
          <h4>媒体库绑定</h4>
          {bindingError && <p role="alert">{bindingError}</p>}
          {bindings && (
            <>
              {servers.map((s) => {
                const b = bindings.find((v) => v.media_server_id === s.id);
                return (
                  <div className="line" key={s.id}>
                    <label className="check">
                      <input
                        type="checkbox"
                        checked={!!b}
                        onChange={() =>
                          setBindings(
                            b
                              ? bindings.filter((v) => v !== b)
                              : [
                                  ...bindings,
                                  { media_server_id: s.id, library_id: null },
                                ],
                          )
                        }
                      />
                      {s.name}
                    </label>
                    {b && (
                      <>
                        <select
                          aria-label={"绑定媒体库 " + s.name}
                          value={b.library_id || ""}
                          onChange={(e) =>
                            setBindings(
                              bindings.map((v) =>
                                v === b
                                  ? { ...v, library_id: e.target.value || null }
                                  : v,
                              ),
                            )
                          }
                        >
                          <option value="">整个服务器</option>
                          {b.library_id &&
                            !catalog[s.id]?.some(
                              (v) => v.id === b.library_id,
                            ) && <option>{b.library_id}</option>}
                          {catalog[s.id]?.map((l) => (
                            <option key={l.id} value={l.id}>
                              {l.name}
                            </option>
                          ))}
                        </select>
                        <button
                          className="quiet"
                          onClick={() =>
                            void act(async () => {
                              const list = await call<Library[]>(
                                base + "/media-servers/" + s.id + "/libraries",
                              );
                              setCatalog((old) => ({ ...old, [s.id]: list }));
                            }, "媒体库已读取")
                          }
                        >
                          读取库
                        </button>
                      </>
                    )}
                  </div>
                );
              })}
              <button
                onClick={() =>
                  void act(
                    () => call(endpoint + "/servers", "PUT", bindings),
                    "绑定已保存",
                  )
                }
              >
                保存绑定
              </button>
            </>
          )}
          <h4>测试定点入库</h4>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              const form = e.currentTarget;
              const f = new FormData(form);
              const secret = String(f.get("secret") || "").trim();
              const secretInput = form.elements.namedItem("secret");
              if (secretInput instanceof HTMLInputElement)
                secretInput.value = "";
              void act(async () => {
                const r = await client(secret, signal)<{ status: string }>(
                  base + "/sync/trigger-path",
                  "POST",
                  { task_id: task.id, path: f.get("path") },
                );
                if (r.status === "resumed_paused_run")
                  return "已优先续扫原运行，请在完成后重新触发目标路径";
              }, "定点请求已受理");
            }}
          >
            <div className="fields">
              <label>
                远端目录
                <input name="path" required />
              </label>
              <label>
                Webhook Secret
                <input
                  name="secret"
                  type="password"
                  autoComplete="off"
                  required
                />
              </label>
            </div>
            <button>触发指定目录</button>
          </form>
        </>
      )}
    </>
  );
}
