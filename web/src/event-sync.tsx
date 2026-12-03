import { useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { base, date, type Account, type Action, type Call, type Task } from "./api";

type EventMetrics = {
  pending: number; needs_review: number; oldest_pending_at: string | null;
  batches: string; directory_requests: string; merged_reconciliations: string;
  quiet_seconds: number; max_wait_seconds: number; batch_max_hints: number;
};
function EventTelemetry({ metrics }: { metrics?: EventMetrics }) {
  if (!metrics) return null;
  const seconds = metrics.oldest_pending_at ? Math.max(0, Math.floor((Date.now() - Date.parse(metrics.oldest_pending_at)) / 1000)) : null;
  const age = seconds === null ? "无积压" : seconds < 60 ? `${seconds} 秒` : seconds < 3600 ? `${Math.floor(seconds / 60)} 分钟` : `${Math.floor(seconds / 3600)} 小时 ${Math.floor(seconds % 3600 / 60)} 分钟`;
  return <section aria-label="事件请求统计">
    <dl>
      <div><dt>待处理事件</dt><dd>{metrics.pending}</dd></div>
      <div><dt>最长等待</dt><dd>{age}</dd></div>
      <div><dt>已记录目录请求</dt><dd>{metrics.directory_requests}</dd></div>
      <div><dt>合并省去的重复核对</dt><dd>{metrics.merged_reconciliations}</dd></div>
      <div><dt>处理批次</dt><dd>{metrics.batches}</dd></div>
    </dl>
    <small>累计统计来自保留的事件运行记录。目录请求含重试，不含事件采集、位置查询和下载；合并数按省去的核对次数计。</small>
    <p>同目录静默 {metrics.quiet_seconds} 秒后聚合处理，最长聚合等待 {metrics.max_wait_seconds} 秒，每批最多 {metrics.batch_max_hints} 条。到期后仍需等待调度、队列和配额。</p>
  </section>;
}
export type EventStatus = { metrics?: EventMetrics; configured: boolean; enabled: boolean; coverage_gap?: boolean; last_success_at?: string | null; issue_code?: string | null; pending: number; needs_review: number };
const issues: Record<string, string> = {
  AUTH_REQUIRED: "事件授权失效，请重新扫码", RATE_LIMITED: "事件接口限流，冷却后重试", UPSTREAM_UNAVAILABLE: "事件接口暂时不可用，稍后重试",
  COVERAGE_LIMIT: "事件历史超过单轮上限，请手动扫描需要核对的目录", MANUAL_REVIEW: "远端位置或删除状态需要手动核对", WORK_LIMIT: "目录变化超过自动处理上限，请手动扫描该目录", RECONCILE_FAILED: "目录核对未完成，请查看运行记录",
};
export function EventAuthorization({ account, call, act }: { account: Account; call: Call; act: Action }) {
  const status = account.events;
  const [session, setSession] = useState<{ session_id: string; qrcode: string; expires: number } | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const canvas = useRef<HTMLCanvasElement>(null);
  const endpoint = base + "/accounts/" + account.id + "/events";
  const generation = useRef(0);
  useEffect(() => () => { ++generation.current; }, []);
  useEffect(() => {
    if (session && canvas.current) void QRCode.toCanvas(canvas.current, session.qrcode, { width: 220, margin: 2 }).catch(() => setError("二维码绘制失败，请重新生成"));
  }, [session]);
  useEffect(() => {
    if (!session) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      if (Date.now() >= session!.expires) { if (active) { setSession(null); setError("二维码已过期，请重新生成"); } return; }
      try {
        const result = await call<{ status: string }>(endpoint + "/qr/" + session!.session_id, "POST");
        if (!active) return;
        if (result.status === "authorized") {
          setSession(null); setError(""); void act(async () => {}, "事件授权已完成，将自动采集变化"); return;
        }
        if (result.status === "expired") { setSession(null); setError("二维码已过期或取消，请重新生成"); return; }
      } catch (e) { if (active) setError(String(e)); }
      if (active) timer = setTimeout(() => void poll(), 3000);
    }
    timer = setTimeout(() => void poll(), 1000);
    return () => { active = false; clearTimeout(timer); };
  }, [session, endpoint, call, act]);
  async function start() {
    const seq = ++generation.current;
    setBusy(true); setSession(null); setError("");
    try {
      const qr = await call<{ session_id: string; qrcode: string; expires_in: number }>(endpoint + "/qr", "POST");
      if (seq === generation.current) setSession({ ...qr, expires: Date.now() + qr.expires_in * 1000 });
    } catch (e) { if (seq === generation.current) setError(String(e)); }
    finally { if (seq === generation.current) setBusy(false); }
  }
  return <section className="card" aria-label="事件同步授权">
    <h3>事件同步</h3>
    <p>{status?.configured ? (status.enabled ? "已启用" : "已暂停") : "尚未授权"} · 待处理 {status?.pending ?? 0} · 待核对 {status?.needs_review ?? 0}</p>
    <EventTelemetry metrics={status?.metrics} />
    {status?.coverage_gap && <p role="status">离线时间超过事件观察窗口，可能遗漏变化。请手动选择相关目录核对，再确认此提示。</p>}
    <p>最近完整采集：{date(status?.last_success_at ?? null)}</p>
    {status?.issue_code && <p role="status">{issues[status.issue_code] ?? status.issue_code}</p>}
    <p>使用当前账号扫码建立事件登录，每分钟读取变化。首次入库和完整核对请在任务中手动选择目录扫描。</p>
    <div className="actions">
      <button type="button" className="quiet" disabled={busy || account.status !== "ACTIVE"} onClick={() => void start()}>{busy ? "正在生成二维码…" : "扫码授权事件同步"}</button>
      {status?.configured && <button type="button" className="quiet" onClick={() => void act(() => call(endpoint, "PATCH", { enabled: !status.enabled }), status.enabled ? "事件同步已暂停" : "事件同步已启用")}>{status.enabled ? "暂停事件同步" : "启用事件同步"}</button>}
    </div>
    {status?.coverage_gap && <button type="button" className="quiet" onClick={() => void act(() => call(endpoint, "PATCH", { enabled: status.enabled, acknowledge_gap: true }), "已确认覆盖提示")}>已手动核对，确认覆盖提示</button>}
    {session && <><canvas ref={canvas} aria-label="115 事件授权二维码" /><p>在 115 App 扫码并确认；账号必须与当前 OpenAPI 授权一致。</p></>}
    {error && <p role="alert">{error}</p>}
  </section>;
}

type Directory = { id: string; name: string; path: string };
type Page = { current: Directory; breadcrumbs: Directory[]; directories: Directory[]; next_offset: string | null };
export function ScopedScan({ task, call, act }: { task: Task; call: Call; act: Action }) {
  const [directory, setDirectory] = useState("");
  const [page, setPage] = useState<Page | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const [offsets, setOffsets] = useState(["0"]);
  const generation = useRef(0);
  useEffect(() => () => { ++generation.current; }, []);
  async function browse(id: string, cursors = ["0"]) {
    const seq = ++generation.current;
    setLoading(true); setError(""); setPage(null);
    try {
      const result = await call<Page>(base + "/accounts/" + task.account_id + "/directories?" + new URLSearchParams({ parent_id: id, offset: cursors[cursors.length - 1], limit: "100" }));
      if (!result.breadcrumbs.some((d) => d.id === task.remote_root_id)) throw new Error("目录不属于当前任务");
      if (seq === generation.current) { setPage(result); setOffsets(cursors); }
    } catch (e) { if (seq === generation.current) setError(String(e)); }
    finally { if (seq === generation.current) setLoading(false); }
  }
  const breadcrumbs = page?.breadcrumbs.slice(page.breadcrumbs.findIndex((d) => d.id === task.remote_root_id)) ?? [];
  return <section className="card" aria-label="手动目录扫描">
    <h3>手动扫描目录</h3>
    <p>扫描选中目录及子目录，按删除宽限和预算检查其中的托管文件。全量扫描不会自动调度；暂停后需在这里指定同一目录继续。</p>
    {task.cron_expr && <p>旧全量 Cron 已停用：<code>{task.cron_expr}</code></p>}
    <form onSubmit={(e) => { e.preventDefault(); if (!directory) return; void act(() => call(base + "/sync-tasks/" + task.id + "/run", "POST", { mode: "FULL", directory, ...(!task.enabled ? { force: true } : {}) }), "指定目录扫描已受理"); }}>
      <label>扫描目录（相对任务根）<input required value={directory} onChange={(e) => setDirectory(e.target.value)} placeholder="例如 Movies/2026；/ 表示任务根目录" /></label>
      <small>任务根：{task.remote_root_path}。输入 / 代表明确选择整个任务根目录。</small>
      <div className="actions"><button type="button" className="quiet" disabled={loading} onClick={() => void browse(task.remote_root_id)}>选择扫描目录</button><button disabled={!directory}>扫描所选目录</button></div>
    </form>
    {loading && <p role="status">正在读取目录…</p>}
    {error && <p role="alert">{error}</p>}
    {page && <div aria-label="扫描目录选择">
      <nav className="actions">{breadcrumbs.map((d) => <button type="button" className="quiet" key={d.id} onClick={() => void browse(d.id)}>{d.id === task.remote_root_id ? "任务根目录" : d.name}</button>)}</nav>
      <p>{page.current.path}</p>
      <button type="button" onClick={() => { setDirectory(breadcrumbs.slice(1).map((d) => d.name).join("/") || "/"); setPage(null); }}>使用此扫描目录</button>
      <ul className="directory-list">{page.directories.map((d) => <li key={d.id}><button type="button" className="quiet" onClick={() => void browse(d.id)}>打开 {d.name}</button></li>)}</ul>
      <div className="actions"><button type="button" className="quiet" disabled={offsets.length === 1} onClick={() => void browse(page.current.id, offsets.slice(0, -1))}>上一页目录</button><button type="button" className="quiet" disabled={!page.next_offset} onClick={() => page.next_offset && void browse(page.current.id, [...offsets, page.next_offset])}>下一页目录</button></div>
    </div>}
  </section>;
}

type Job = { id: string; file_id: string; name: string; parent_id: string; pending: boolean; needs_review: boolean; issue_code: string | null; last_run_id: string | null };
export function EventJobs({ task, call, act, revision }: { task: Task; call: Call; act: Action; revision?: number }) {
  const [jobs, setJobs] = useState<Job[]>([]);
  const [metrics, setMetrics] = useState<EventMetrics>();
  const [error, setError] = useState("");
  const endpoint = base + "/sync-tasks/" + task.id + "/events";
  useEffect(() => {
    let active = true;
    void call<{ items: Job[]; metrics?: EventMetrics }>(endpoint).then((v) => { if (active) { setJobs(v.items); setMetrics(v.metrics); setError(""); } }).catch((e) => { if (active) setError(String(e)); });
    return () => { active = false; };
  }, [call, endpoint, revision]);
  return <section aria-label="事件处理队列"><h3>事件待处理与核对</h3>
    <EventTelemetry metrics={metrics} />
    <p>显示最近 100 项。事件用于发现变化；删除与恢复的最终核对由手动目录扫描完成。</p>
    {error && <p role="alert">{error}</p>}
    {!error && !jobs.length && <p>暂无待处理提示。事件历史可能遗漏变化，需完整核对时请手动选择目录。</p>}
    {jobs.map((j) => <div className="card" key={j.id}><strong>{j.name}</strong><p>文件 ID {j.file_id} · 父目录 ID {j.parent_id}</p><p>{j.pending ? "等待处理" : issues[j.issue_code ?? ""] ?? "请核对目录"}</p>{j.last_run_id && <small>运行记录：{j.last_run_id}</small>}
      <div className="actions"><button className="quiet" disabled={j.pending} onClick={() => void act(() => call(endpoint + "/" + j.id, "POST"), "已重新加入事件队列")}>重新核对</button>{j.needs_review && <button className="quiet" onClick={() => void act(() => call(endpoint + "/" + j.id, "DELETE"), "已移除核对提示")}>已核对，移除提示</button>}</div></div>)}
  </section>;
}
