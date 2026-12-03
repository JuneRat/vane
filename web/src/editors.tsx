import { useState, useEffect, useRef } from "react";
import QRCode from "qrcode";
import { EventAuthorization, EventJobs, ScopedScan } from "./event-sync";
import { DirectoryPicker } from "./directory-picker";
import { RunStop } from "./runs";
import { Prewarm } from "./prewarm";
import { Schedule } from "./schedule";
import { TaskSettings, taskSettings } from "./task-settings";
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
  type Run,
} from "./api";
type Props = { call: Call; act: Action; onCreated?: () => void };
const quotaFields: Record<string, { label: string; min: number; max: number; step: string }> = {
  list_qps: { label: "目录列举速率（次/秒）", min: 0.001, max: 100, step: "any" },
  downurl_qps: { label: "取链速率（次/秒）", min: 0.001, max: 100, step: "any" },
  qpm: { label: "每分钟取链上限", min: 1, max: 4294967295, step: "1" },
  qph: { label: "每小时取链上限", min: 1, max: 4294967295, step: "1" },
  p0_reserve_ratio: { label: "播放保留比例（0.35–0.90）", min: 0.35, max: 0.9, step: "any" },
  p2_max_hour_utilization: { label: "后台小时配额使用上限（0–1）", min: 0.001, max: 1, step: "any" },
  sync_cooldown_secs: { label: "同步冷却（秒）", min: 1, max: 86400, step: "1" },
  playback_cooldown_secs: { label: "播放冷却（秒）", min: 1, max: 86400, step: "1" },
};
export function AccountEditor({
  account,
  tasks,
  call,
  act,
}: { account: Account; tasks: Task[] } & Props) {
  const owned = tasks.filter((t) => t.account_id === account.id);
  return (
    <>
    <form
      onSubmit={(e) => {
        e.preventDefault();
        const f = new FormData(e.currentTarget);
        void act(
          () =>
            call(base + "/accounts/" + account.id, "PATCH", {
              name: String(f.get("account_name")).trim(),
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
        <label>账号名称<input required name="account_name" maxLength={128} defaultValue={account.name} /></label>
        {Object.entries(account.limits).map(([key, v]) => (
          <label key={key}>
            {quotaFields[key]?.label ?? key}
            <input
              required
              name={key}
              type="number"
              step={quotaFields[key]?.step ?? "any"}
              min={quotaFields[key]?.min}
              max={quotaFields[key]?.max}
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
    <div className="actions">
      <button className="quiet" type="button"
        onClick={() => {
          const disabled = account.status === "DISABLED";
          if (!disabled && !confirm("停用账号「" + account.name + "」？该账号的同步与取链将不可用。")) return;
          void act(() => call(base + "/accounts/" + account.id, "PATCH", { status: disabled ? "ACTIVE" : "DISABLED" }), disabled ? "账号已启用" : "账号已停用");
        }}>{account.status === "DISABLED" ? "启用账号" : "停用账号"}</button>
      <button className="danger" type="button" disabled={owned.length > 0}
        onClick={() => {
          if (!confirm("删除账号「" + account.name + "」及保存的授权凭据？再次使用需要扫码授权。")) return;
          void act(() => call(base + "/accounts/" + account.id, "DELETE"), "账号已删除");
        }}>删除账号</button>
    </div>
    <EventAuthorization account={account} call={call} act={act} />
    {account.status === "REAUTH_REQUIRED" && <p>授权已失效，请使用下方重新授权恢复账号。</p>}
    {owned.length > 0 && <small>删除账号前，请先删除其 {owned.length} 个同步任务：{owned.map((t) => t.name).join("、")}。</small>}
    </>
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
  runs = [],
  accounts,
  servers,
  call,
  act,
  signal,
  onCreated,
  revision = 0,
}: {
  task?: Task;
  runs?: Run[];
  accounts: Account[];
  servers: Server[];
  signal: AbortSignal;
  revision?: number;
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
            cron_expr: null,
            incremental_cron_expr: f.get("inc") || null,
            ...taskSettings(f),
            ...(task?.has_records !== false && task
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
          {(!task || task.has_records === false) && (
            <>
              <DirectoryPicker accounts={accounts} task={task} call={call} />
              <label>
                本地媒体目录
                <input required name="local" defaultValue={task?.local_root} placeholder="/media/Movies" />
              </label>
            </>
          )}
          <p>全量扫描仅支持手动选择目录；自动同步使用事件与时间增量。</p>
          <Schedule name="inc" label="增量" initial={task?.incremental_cron_expr} />
        </div>
        <label className="check">
          <input
            type="checkbox"
            name="enabled"
            defaultChecked={task?.enabled ?? true}
          />
          启用
        </label>
        {task && task.has_records !== false && (
          <p>
            远端根目录 <code>{task.remote_root_path}</code> · ID{" "}
            <code>{task.remote_root_id}</code>
            <br />
            本地根目录 <code>{task.local_root}</code>
            <small>已有运行或文件记录，账号与根目录已锁定。调整归属需要另建任务。</small>
          </p>
        )}
        <TaskSettings task={task} />
        <button disabled={!task && !accounts.length}>保存任务</button>
      </form>
      {task && (
        <>
          <ScopedScan task={task} call={call} act={act} />
          <EventJobs task={task} call={call} act={act} revision={revision} />
          <Prewarm taskId={task.id} call={call} act={act} revision={revision} />
          <p>
            增量水印 <code>{date(task.incremental_watermark)}</code>
          </p>
          <div className="actions">
            {runs.filter((run) => run.task_id === task.id && ["RUNNING", "PAUSED_COOLDOWN"].includes(run.status)).map((run) => <RunStop key={run.id} run={run} call={call} act={act} />)}
            {["INCREMENTAL"].map((mode) => (
              <button
                className="quiet"
                key={mode}
                onClick={() =>
                  (task.enabled || confirm("任务已停用，仍要手动运行一次？定时调度保持停用。")) && void act(
                    () => call(endpoint + "/run", "POST", { mode, ...(!task.enabled ? { force: true } : {}) }),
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
          <div className="danger-zone">
            <h4>删除任务</h4>
            <p>删除任务会清除文件管理记录、运行历史、媒体库绑定、预热设置和待审批记录。本地文件及网盘源文件保留；已有播放链接可能因失去托管记录而不可用。</p>
            <button className="danger" type="button" onClick={() => {
              if (prompt("删除任务将清除管理记录并使相关播放链接失效。请输入任务名称「" + task.name + "」确认：") !== task.name) return;
              void act(() => call(endpoint, "DELETE"), "任务已删除，本地文件已保留");
            }}>删除任务</button>
          </div>
        </>
      )}
    </>
  );
}
