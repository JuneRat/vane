import { useEffect, useRef, useState } from "react";
import { base, date, type Action, type Call } from "./api";
import { Schedule } from "./schedule";

type Settings = {
  enabled: boolean;
  cron_expr: string;
  interval_secs: number;
  max_items: number;
};
type View = {
  config: Settings;
  manual_requested: boolean;
  next_run_at: string | null;
  state: {
    status: string;
    checked: number;
    warmed: number;
    skipped: number;
    failed: number;
    message: string | null;
  };
};
const statuses: Record<string, string> = {
  IDLE: "尚未运行", RUNNING: "运行中", WAITING: "等待重试", COMPLETED: "本轮完成", PARTIAL: "达到本轮上限", ERROR: "本轮失败",
};

export function Prewarm({ taskId, call, act, revision = 0 }: { taskId: string; call: Call; act: Action; revision?: number }) {
  const [view, setView] = useState<View | null>(null);
  const [saved, setSaved] = useState(0);
  const request = useRef(0);
  const [error, setError] = useState("");
  const endpoint = base + "/sync-tasks/" + taskId + "/prewarm";
  useEffect(() => {
    let active = true;
    const seq = ++request.current;
    void call<View>(endpoint).then((v) => { if (active && seq === request.current) { setView(v); setError(""); } }).catch((e) => { if (active && seq === request.current) setError(String(e)); });
    return () => { active = false; };
  }, [call, endpoint, revision]);
  if (!view) return error ? <p role="alert">{error}</p> : <p>正在读取预热设置…</p>;
  return <section aria-label="MediaInfo 预热">
    <h3>MediaInfo 预热</h3>
    <p>按计划补齐音视频轨，跳过信息完整的条目。播放繁忙或配额不足时等待。</p>
    <p>开启 Emby/Jellyfin 的 NFO Saver 后，预热请求可能触发服务器改写 NFO 并移除自定义注释。需要保留原文件时，请关闭保存器或将媒体目录只读挂载给媒体服务器。</p>
    {error && <p role="alert">预热状态刷新失败，显示上次数据：{error}</p>}
    <form key={saved} onSubmit={(e) => {
      e.preventDefault();
      const f = new FormData(e.currentTarget);
      void act(async () => {
        ++request.current;
        setView(await call<View>(endpoint, "PUT", {
          enabled: f.has("enabled"), cron_expr: f.get("cron"),
          interval_secs: Number(f.get("interval")), max_items: Number(f.get("limit")),
        }));
        setSaved((v) => v + 1);
        setError("");
      }, "预热设置已保存");
    }}>
      <label className="check"><input type="checkbox" name="enabled" defaultChecked={view.config.enabled} />启用定时预热</label>
      <div className="fields">
        <Schedule name="cron" label="预热" initial={view.config.cron_expr} required />
        <label>探测间隔（秒）<input required type="number" name="interval" min={10} max={3600} defaultValue={view.config.interval_secs} /></label>
        <label>每轮最多检查条目<input required type="number" name="limit" min={1} max={1000} defaultValue={view.config.max_items} /></label>
      </div>
      <small>默认 UTC 18:00（北京时间次日 02:00）。关闭后停止后续探测，正在处理的请求可能完成。</small>
      <div className="actions"><button>保存预热设置</button><button type="button" className="quiet" disabled={view.manual_requested || ["RUNNING", "WAITING"].includes(view.state.status)} onClick={() => void act(async () => {
        ++request.current; setView(await call<View>(endpoint + "/run", "POST")); setError("");
      }, "单次预热已排队，按已保存设置执行")}>立即预热一次</button><button type="button" className="quiet" onClick={() => void act(async () => { ++request.current; setView(await call<View>(endpoint)); setError(""); }, "预热状态已刷新")}>刷新预热状态</button></div>
    </form>
    <small>立即预热使用已保存设置，保留定时开关；上轮刚结束时仍等待间隔或失败退避。需先启用任务并绑定媒体实例。</small>
    <p>{view.manual_requested && "单次预热已排队 / 执行中 · "}{statuses[view.state.status] || view.state.status} · 已检查 {view.state.checked} · 已补齐 {view.state.warmed} · 已跳过 {view.state.skipped} · 失败 {view.state.failed}<br />{view.state.message}<br />下次调度：{date(view.next_run_at)}</p>
  </section>;
}
