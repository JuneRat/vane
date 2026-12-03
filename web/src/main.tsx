import React, {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createRoot } from "react-dom/client";
import {
  base,
  client,
  date,
  load,
  type Action,
  type Data,
  type Account,
} from "./api";
import { AccountEditor, Authorize, ServerEditor, TaskEditor } from "./editors";
import { Runs, RunHistory } from "./runs";
import { Operations } from "./operations";
import { Approvals } from "./approvals";
import { ManagedFiles } from "./files";
import "./style.css";

const sections = [
  "总览",
  "网盘账号",
  "媒体服务器",
  "同步任务",
  "托管文件",
  "删除审批",
  "运行记录",
  "节点与运维",
] as const;
const icons = ["◫", "◉", "▤", "⇄", "▧", "☑", "◷", "◎"];
function Brand() {
  return (
    <div className="brand">
      <i aria-hidden="true">V</i>Vane
    </div>
  );
}
function Quota({ a }: { a: Account }) {
  const q = a.quota_state,
    snap = q.window_snapshot;
  const [tick, setTick] = useState(0);
  const now = Date.now();
  useEffect(() => {
    const next = Math.min(
      ...[
        q.sync_cooldown_until,
        q.refresh_cooldown_until,
        q.playback_cooldown_until,
      ]
        .map((t) => (t ? Date.parse(t) : NaN))
        .filter((t) => t > Date.now()),
    );
    if (!Number.isFinite(next)) return;
    const timer = setTimeout(
      () => setTick((n) => n + 1),
      Math.min(2147483647, Math.max(1, next - Date.now())),
    );
    return () => clearTimeout(timer);
  }, [q, tick]);
  const days = Math.ceil(
    (Date.parse(a.refresh_token_expires_at) - Date.now()) / 86400000,
  );
  return (
    <div className="quota">
      <div>
        <strong>{a.name}</strong>
        <small>Refresh Token 剩余 {days} 天</small>
      </div>
      {(["minute", "hour"] as const).map((k, i) => {
        const max = a.limits[i ? "qph" : "qpm"],
          used = snap?.windows?.[k] ?? 0;
        return (
          <div key={k}>
            <small>
              {i ? "小时" : "分钟"}配额　{used} / {max}
            </small>
            <progress max={max} value={used} />
          </div>
        );
      })}
      <div>
        {["sync", "playback"].map((k) => (
          <small key={k}>
            {k === "sync" ? "同步" : "播放"} ·{" "}
            {snap?.breakers?.[k]?.state ?? "尚无采样"}{" "}
            {snap?.breakers?.[k] &&
              "× " + snap.breakers[k].effective_factor.toFixed(2)}
          </small>
        ))}
      </div>
      {(["sync", "playback", "refresh"] as const).map((k) => {
        const until = q[`${k}_cooldown_until`];
        return until && Date.parse(until) > now ? (
          <small key={k}>
            {k} 冷却至 {date(until)}
          </small>
        ) : null;
      })}
    </div>
  );
}
function Console({ token, logout }: { token: string; logout: () => void }) {
  const [tab, setTab] = useState<number>(0),
    [data, setData] = useState<Data | null>(null),
    [error, setError] = useState(""),
    [notice, setNotice] = useState(""),
    [busy, setBusy] = useState(false),
    [open, setOpen] = useState(""),
    [refreshSeconds, setRefreshSeconds] = useState(10),
    [revision, setRevision] = useState(0),
    [refreshedAt, setRefreshedAt] = useState<string | null>(null),
    [refreshError, setRefreshError] = useState("");
  const ctrl = useMemo(() => new AbortController(), []),
    call = useMemo(() => client(token, ctrl.signal), [token, ctrl]),
    seq = useRef(0),
    working = useRef(false),
    reading = useRef(false);
  const reload = useCallback(async () => {
    const n = ++seq.current;
    reading.current = true;
    try {
      const d = await load(call);
      if (n === seq.current) {
        setData(d);
        setRevision((v) => v + 1);
        setRefreshedAt(new Date().toISOString());
        setRefreshError("");
      }
    } catch (e) {
      if (n === seq.current) throw e;
    } finally {
      if (n === seq.current) reading.current = false;
    }
  }, [call]);
  useEffect(() => {
    void reload().catch((e) => setRefreshError(String(e)));
    return () => {
      ctrl.abort();
    };
  }, [reload, ctrl]);
  useEffect(() => {
    if (!refreshSeconds) return;
    const refresh = () => {
      if (document.visibilityState !== "visible" || working.current || reading.current) return;
      void reload().catch((e) => setRefreshError(String(e)));
    };
    const timer = setInterval(refresh, refreshSeconds * 1000);
    document.addEventListener("visibilitychange", refresh);
    return () => { clearInterval(timer); document.removeEventListener("visibilitychange", refresh); };
  }, [reload, refreshSeconds]);
  const act = useCallback<Action>(
    async (fn, msg) => {
      if (working.current) return;
      working.current = true;
      ++seq.current; // A read started before a write must not replace its result.
      setBusy(true);
      setError("");
      setNotice("");
      try {
        const result = await fn();
        setNotice(typeof result === "string" ? result : msg);
        await reload();
      } catch (e) {
        setError(String(e));
      } finally {
        working.current = false;
        reading.current = false;
        setBusy(false);
      }
    },
    [reload],
  );
  const closeNew = useCallback(
    () => setOpen((current) => (current === "new" ? "" : current)),
    [],
  );
  function navigate(n: number) {
    setTab(n);
    setOpen("");
    setError("");
    setNotice("");
  }
  function row(
    id: string,
    title: string,
    detail: string,
    content: React.ReactNode,
  ) {
    return (
      <article className="entry" key={id}>
        <button
          className="row"
          aria-expanded={open === id}
          onClick={() => setOpen(open === id ? "" : id)}
        >
          <strong>{title}</strong>
          <span>
            {detail}　{open === id ? "−" : "＋"}
          </span>
        </button>
        {open === id && <div className="editor">{content}</div>}
      </article>
    );
  }
  return (
    <div className="shell">
      <aside>
        <Brand />
        <nav aria-label="主导航">
          {sections.map((x, i) => (
            <button
              key={x}
              aria-current={i === tab ? "page" : undefined}
              onClick={() => navigate(i)}
            >
              <b aria-hidden="true">{icons[i]}</b>
              {x}
            </button>
          ))}
        </nav>
        <button className="leave" onClick={logout}>
          退出控制面
        </button>
      </aside>
      <main>
        <header>
          <div>
            <span className="crumb">控制面　/　{sections[tab]}</span>
            <h1>{sections[tab]}</h1>
          </div>
          <div className="refresh-tools">
          <label>自动刷新<select aria-label="自动刷新" value={refreshSeconds} onChange={(e) => setRefreshSeconds(Number(e.target.value))}>
            <option value={0}>关闭</option><option value={10}>每 10 秒</option><option value={30}>每 30 秒</option><option value={60}>每 60 秒</option>
          </select></label>
          <button
            className="quiet"
            disabled={busy}
            onClick={() => void act(async () => {}, "数据已刷新")}
          >
            ↻　刷新
          </button>
          </div>
        </header>
        {refreshedAt && <small className="refresh-time">上次更新：{date(refreshedAt)}</small>}
        {refreshError && <p role="alert" className="alert">自动刷新失败，当前显示上次成功的数据：{refreshError}</p>}
        {error && (
          <p role="alert" className="alert">
            {error}
          </p>
        )}
        {notice && (
          <p role="status" className="notice">
            {notice}
          </p>
        )}
        {!data && !error && !refreshError && <p>正在读取控制面…</p>}
        {data && (
          <fieldset disabled={busy} className="body">
            {tab === 0 && (
              <>
                <div className="cards">
                  {[
                    ["服务状态", data.health.status === "ok" ? "在线" : "降级"],
                    ["网盘账号", data.accounts.length],
                    ["同步任务", data.tasks.length],
                    ["待审批", data.pending.length],
                  ].map(([k, v]) => (
                    <div key={k}>
                      <small>{k}</small>
                      <strong>{v}</strong>
                    </div>
                  ))}
                </div>
                <section className="panel">
                  <h2>账号配额</h2>
                  {data.accounts.map((a) => (
                    <Quota key={a.id} a={a} />
                  ))}
                  {!data.accounts.length && (
                    <p className="empty">尚未绑定网盘账号。</p>
                  )}
                </section>
                <section className="panel">
                  <h2>近期运行</h2>
                  <Runs runs={data.runs} tasks={data.tasks} call={call} act={act} pollSeconds={busy ? 0 : refreshSeconds ? 2 : 0} />
                </section>
              </>
            )}
            {tab === 1 && (
              <>
                {row(
                  "new",
                  "添加 115 账号",
                  "扫码授权",
                  <Authorize call={call} act={act} onCreated={closeNew} />,
                )}
                {data.accounts.map((a) =>
                  row(
                    a.id,
                    a.name,
                    a.status,
                    <>
                      <Quota a={a} />
                      <AccountEditor account={a} tasks={data.tasks} call={call} act={act} />
                      <Authorize account={a} call={call} act={act} />
                    </>,
                  ),
                )}
              </>
            )}
            {tab === 2 && (
              <>
                {row(
                  "new",
                  "添加媒体服务器",
                  "Emby / Jellyfin",
                  <ServerEditor call={call} act={act} onCreated={closeNew} />,
                )}
                {data.servers.map((s) =>
                  row(
                    s.id,
                    s.name,
                    s.server_kind,
                    <ServerEditor server={s} call={call} act={act} />,
                  ),
                )}
              </>
            )}
            {tab === 3 && (
              <>
                {row(
                  "new",
                  "创建同步任务",
                  "网盘 → 媒体目录",
                  <TaskEditor
                    runs={data.runs}
                    signal={ctrl.signal}
                    onCreated={closeNew}
                    accounts={data.accounts}
                    servers={data.servers}
                    call={call}
                    act={act}
                  />,
                )}
                {data.tasks.map((t) =>
                  row(
                    t.id,
                    t.name,
                    t.enabled ? "已启用" : "已停用",
                    <TaskEditor
                    runs={data.runs}
                      signal={ctrl.signal}
                      task={t}
                      revision={revision}
                      accounts={data.accounts}
                      servers={data.servers}
                      call={call}
                      act={act}
                    />,
                  ),
                )}
              </>
            )}
            {tab === 4 && <ManagedFiles call={call} act={act} tasks={data.tasks} revision={revision} onRuns={() => navigate(6)} />}
            {tab === 5 && (
              <Approvals
                pending={data.pending}
                tasks={data.tasks}
                call={call}
                act={act}
                reload={reload}
              />
            )}
            {tab === 6 && <RunHistory call={call} act={act} tasks={data.tasks} revision={revision} pollSeconds={busy ? 0 : refreshSeconds ? 2 : 0} />}
            {tab === 7 && <Operations call={call} health={data.health} revision={revision} tasks={data.tasks} servers={data.servers} />}
          </fieldset>
        )}
      </main>
    </div>
  );
}
function App() {
  const [token, setToken] = useState(""),
    [error, setError] = useState(""),
    [pending, setPending] = useState(false);
  if (token) return <Console token={token} logout={() => setToken("")} />;
  return (
    <main className="login">
      <Brand />
      <section>
        <h1>登录控制面</h1>
        <p>使用 Vane 的管理员令牌管理媒体库。</p>
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            const form = e.currentTarget;
            const t = String(new FormData(form).get("token") || "").trim();
            setPending(true);
            setError("");
            try {
              await client(t)(base + "/accounts");
              form.reset();
              setToken(t);
            } catch (e) {
              setError(String(e));
            } finally {
              setPending(false);
            }
          }}
        >
          <label>
            管理员令牌
            <input
              name="token"
              type="password"
              autoComplete="off"
              required
              autoFocus
            />
          </label>
          {error && <p role="alert">{error}</p>}
          <button disabled={pending}>
            {pending ? "正在验证…" : "进入控制面　→"}
          </button>
        </form>
      </section>
    </main>
  );
}
createRoot(document.getElementById("root")!).render(<App />);
