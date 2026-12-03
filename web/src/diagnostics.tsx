import { useEffect, useRef, useState } from "react";
import { base, date, type Binding, type Call, type Server, type Task } from "./api";

type Sample = { id: string; path: string };
type Check = { id: string; title: string; status: "PASS" | "FAIL" | "WARN" | "SKIP"; detail: string; advice: string };
type Report = { task_id: string; media_server_id: string; checked_at: string; checks: Check[] };
const statuses = { PASS: "通过", FAIL: "失败", WARN: "待确认", SKIP: "未验证" };

export function Diagnostics({ call, tasks, servers }: { call: Call; tasks: Task[]; servers: Server[] }) {
  const [selected, setSelected] = useState(tasks[0]?.id || "");
  const task = tasks.find((t) => t.id === selected);
  return <section className="panel" aria-label="部署自检">
    <h2>部署自检</h2>
    <p>选择一个任务，逐项检查挂载、媒体库和直链播放。检查会创建并清理一个临时文件，可能消耗少量网盘取链配额。</p>
    <label>自检任务<select value={selected} onChange={(e) => setSelected(e.target.value)}>
      <option value="">选择任务</option>{tasks.map((t) => <option key={t.id} value={t.id}>{t.name}</option>)}
    </select></label>
    {task ? <DiagnosticForm key={task.id} task={task} call={call} servers={servers} /> : <p className="empty">先创建或选择一个同步任务。</p>}
  </section>;
}
function DiagnosticForm({ call, task, servers }: { call: Call; task: Task; servers: Server[] }) {
  const [server, setServer] = useState("");
  const [samples, setSamples] = useState<Sample[]>([]);
  const [sample, setSample] = useState("");
  const [itemId, setItemId] = useState("");
  const [proxyBase, setProxyBase] = useState("");
  const [userToken, setUserToken] = useState("");
  const [playback, setPlayback] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [report, setReport] = useState<Report | null>(null);
  const generation = useRef(0);
  useEffect(() => {
    const requests = generation;
    const seq = ++requests.current;
    void Promise.all([
      call<Sample[]>(base + "/sync-tasks/" + task.id + "/diagnostic-samples"),
      call<Binding[]>(base + "/sync-tasks/" + task.id + "/servers"),
    ]).then(([files, bindings]) => {
      if (generation.current !== seq) return;
      setSamples(files); setSample(files[0]?.id || ""); setServer(bindings[0]?.media_server_id || "");
    }).catch((e) => { if (generation.current === seq) setError(String(e)); })
      .finally(() => { if (generation.current === seq) setLoading(false); });
    return () => { ++requests.current; };
  }, [call, task.id]);
  async function run() {
    const seq = ++generation.current;
    setBusy(true); setReport(null); setError("");
    const credentials = playback ? { proxy_base: proxyBase.trim().replace(/\/$/, ""), user_token: userToken } : undefined;
    setUserToken("");
    try {
      const result = await call<Report>(base + "/sync-tasks/" + task.id + "/diagnostics", "POST", {
        media_server_id: server, sample_id: sample || undefined, item_id: itemId.trim() || undefined, playback: credentials,
      });
      if (generation.current === seq) setReport(result);
    } catch (e) { if (generation.current === seq) setError(String(e)); }
    finally { if (generation.current === seq) setBusy(false); }
  }
  const valid = servers.some((s) => s.id === server);
  return <>
    <form autoComplete="off" onChange={() => setReport(null)} onSubmit={(e) => { e.preventDefault(); void run(); }}>
      <fieldset disabled={loading || busy}>
        <div className="fields">
          <label>自检媒体服务器<select required value={server} onChange={(e) => setServer(e.target.value)}>
            <option value="">选择媒体服务器</option>{server && !valid && <option value={server}>媒体服务器已删除</option>}
            {servers.map((s) => <option key={s.id} value={s.id}>{s.name}{s.enabled ? "" : "（已禁用）"}</option>)}
          </select></label>
          <label>验证样本<select value={sample} onChange={(e) => setSample(e.target.value)}>
            <option value="">自动选择已有样本</option>{samples.map((s) => <option key={s.id} value={s.id}>{s.path}</option>)}
          </select><small>列出最近入库的 30 个活跃视频。没有样本时仍可检查基础配置。</small></label>
        </div>
        <details>
          <summary>播放验证与样本定位</summary>
          <label>媒体条目 ID（可选）<input value={itemId} maxLength={128} onChange={(e) => setItemId(e.target.value)} placeholder="自动搜索找不到样本时填写" /></label>
          <label className="check"><input type="checkbox" checked={playback} onChange={(e) => { setPlayback(e.target.checked); setUserToken(""); }} />验证用户播放 302</label>
          {playback && <div className="fields">
            <label>实际代理地址<input required type="url" value={proxyBase} onChange={(e) => setProxyBase(e.target.value)} placeholder="https://emby.example.com" /></label>
            <label>媒体用户令牌（临时）<input required type="password" autoComplete="off" maxLength={4096} value={userToken} onChange={(e) => setUserToken(e.target.value)} /><small>使用可访问该样本的 Emby / Jellyfin 用户令牌。提交后清空，不保存到服务器或浏览器存储。</small></label>
          </div>}
        </details>
        <p>网络请求从 Vane core 发起。302 通过后，仍需在实际播放设备确认网络和 CDN 可达性。</p>
        <button type="submit" disabled={!valid}>{busy ? "正在逐项检查…" : loading ? "正在读取配置…" : "运行自检"}</button>
      </fieldset>
    </form>
    {busy && <p role="status">正在检查挂载、媒体库和播放链路，每项网络检查最多等待 10 秒。</p>}
    {error && <p role="alert" className="alert">自检未完成：{error}</p>}
    {report && <div className="diagnostic-results" aria-label="自检结果">
      <h3>自检结果</h3><p>检查时间：{date(report.checked_at)} · {report.checks.filter((c) => c.status === "PASS").length} 项通过，{report.checks.filter((c) => c.status === "FAIL").length} 项失败，{report.checks.filter((c) => c.status === "WARN" || c.status === "SKIP").length} 项待确认或未验证</p>
      <ol>{report.checks.map((c) => <li key={c.id} className={"diagnostic-check " + c.status.toLowerCase()}>
        <div><strong>{c.title}</strong><span className={"status " + (c.status === "PASS" ? "good" : "")}>{statuses[c.status]}</span></div>
        <p>{c.detail}</p>{c.advice && <small>{c.advice}</small>}
      </li>)}</ol>
    </div>}
  </>;
}
