import { useState } from "react";
import type { Server } from "../api";
import { Badge } from "../components/ui/Badge";
import { Button } from "../components/ui/Button";
import { Input } from "../components/ui/FormControls";
import { Card } from "../components/ui/Card";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useConsole } from "../lib/console";
import { formatError } from "../lib/format";

type Trace = {
  id: string;
  at_ms: number;
  listener: "client" | "internal";
  kind: string;
  method: string;
  player: string;
  range: string | null;
  content_range: string | null;
  start_ticks: string | null;
  position_ticks: string | null;
  server_id: string | null;
  session: string | null;
  item: string | null;
  resource: string | null;
  status: number;
  action: string;
  reason: string;
  elapsed_ms: number;
  steps: { stage: string; elapsed_ms: number }[];
};
type Snapshot = { remaining_secs: number; capacity: number; rows: Trace[] };
const path = "/api/v1/playback-diagnostics";
const labels: Record<string, string> = {
  info: "播放协商", start: "开始播放", progress: "进度上报", stop: "停止播放",
  stream: "播放流", manifest: "播放清单", resolve: "取链", download: "下载",
  redirect: "直链跳转", origin: "回源", transcode: "转码", reject: "拒绝", passthrough: "透传",
  routed: "路由匹配", item_lookup: "查询条目", item_hit: "条目授权缓存命中",
  item_allowed: "条目可见", managed: "匹配受管源", policy_allowed: "播放权限通过",
  scope_allowed: "来源通过", resolved: "取链完成", link_hit: "直链缓存命中",
  link_miss: "直链缓存未命中", link_recheck_hit: "复查缓存命中",
  link_shared: "等待同一取链请求", link_fetch: "发起网盘取链",
};

function position(ticks: string) {
  const seconds = BigInt(ticks) / 10000000n;
  return [seconds / 3600n, (seconds / 60n) % 60n, seconds % 60n]
    .map((v) => String(v).padStart(2, "0")).join(":");
}

function download(rows: Trace[]) {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([JSON.stringify(rows, null, 2)], {type: "application/json"}));
  link.download = "vane-playback-" + Date.now() + ".json";
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

export function PlaybackDiagnostics({servers}: {servers?: Server[]}) {
  const {call, seconds} = useConsole();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [filter, setFilter] = useState("");
  const query = usePollingQuery<Snapshot>(call, path, snapshot =>
    seconds && snapshot?.remaining_secs ? 5 : seconds, undefined, snapshot => !snapshot.remaining_secs,
  );
  const data = query.data;
  const active = !!data?.remaining_secs;
  const rows = data?.rows ?? [];
  const key = filter.trim().toLowerCase();
  const filtered = key ? rows.filter((r) =>
    r.id === key || r.session === key || r.resource === key || r.item === key
  ) : rows;
  async function toggle(enabled: boolean) {
    setBusy(true);
    setError("");
    try {
      await call(path, "PUT", {enabled});
      setFilter("");
      query.invalidate();
      await query.reload();
    } catch (e) {
      setError(formatError(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Card title="播放诊断与链路追踪" flush
      description="开启后采集 15 分钟，仅在本机内存保留最近 200 条。到期停止，新一轮会清空旧记录。"
      actions={<>
        {data && <Badge tone={active ? "good" : "neutral"} dot>
          {active ? "采集中 · 剩余 " + Math.ceil(data.remaining_secs / 60) + " 分钟" : "未采集"}
        </Badge>}
        {!active && <Button size="sm" disabled={busy || !data} onClick={() => void toggle(true)}>
          {rows.length ? "清空并重新开启" : "开启诊断 15 分钟"}
        </Button>}
        {!!filtered.length && <Button size="sm" variant="secondary" onClick={() => download(filtered)}>导出脱敏记录</Button>}
        {(active || !!rows.length) && <Button size="sm" variant="secondary" disabled={busy} onClick={() => void toggle(false)}>
          {active ? "停止并清空" : "清空记录"}
        </Button>}
      </>}>
      {(error || query.error) && <p role="alert" className="px-4 py-2 text-sm text-danger">{error || query.error}</p>}
      {(active || !!rows.length) && <div className="space-y-2 p-4 text-xs">
        <p className="text-muted">复现一次播放、退出和续播。优先按会话对照请求，同一条目或片源可能包含多次播放。302 后的 CDN 请求与解码结果需从播放器确认。</p>
        <div className="flex flex-wrap items-center gap-2">
          <Input className="max-w-xs" type="search" aria-label="筛选播放追踪"
            placeholder="输入追踪 ID 或匿名标记" maxLength={36}
            value={filter} onChange={(event) => setFilter(event.target.value)} />
          <span>最新在前 · {filtered.length} 条</span>
          {filter && <Button variant="ghost" size="sm" onClick={() => setFilter("")}>取消筛选</Button>}
          <Button size="sm" variant="ghost" onClick={() => void query.reload()}>刷新追踪</Button>
        </div>
        {!filtered.length && <p className="text-muted">{filter ? "没有匹配的追踪记录" : "等待播放请求…"}</p>}
        <div className="max-h-96 divide-y divide-line overflow-y-auto">
          {filtered.map((r) => (
            <details key={r.id} className="py-2 leading-relaxed">
              <summary className="cursor-pointer">
                <span className="font-mono">{new Date(r.at_ms).toLocaleTimeString()}</span>{" "}
                <Badge tone={r.status >= 400 ? "danger" : "neutral"}>{r.status}</Badge>{" "}
                {r.listener === "internal" ? "内部解析" : servers?.find((s) => s.id === r.server_id)?.name ?? "客户端"}
                {" · "}{labels[r.kind] ?? r.kind} · {labels[r.action] ?? r.action}
                {r.player !== "unknown" && " · " + r.player}
                {r.start_ticks && " · 起点 " + position(r.start_ticks)}
                {r.position_ticks && " · 进度 " + position(r.position_ticks)}
                {" · "}{r.elapsed_ms} ms
              </summary>
              <div className="mt-2 space-y-1 rounded-lg bg-subtle p-3 wrap-anywhere">
                <p className="font-mono">{r.method} · {r.reason} · 追踪 ID {r.id}</p>
                <p>Range {r.range ?? "未提供"} · Content-Range {r.content_range ?? "未返回"}</p>
                {!!r.steps.length && <ol className="border-l border-line pl-3">
                  {r.steps.map((s, i) => <li key={i}>+{s.elapsed_ms} ms　{labels[s.stage] ?? s.stage}</li>)}
                </ol>}
                {r.reason === "resolver_scope" && <p>核对媒体服务器直连 IP、内部解析白名单和转发头。</p>}
                {r.action === "origin" && r.status >= 400 && <p>查看同一片源附近的内部解析记录，并核对媒体服务器日志。</p>}
                <div className="flex flex-wrap gap-1">
                  {r.session && <Button size="sm" variant="secondary" onClick={() => setFilter(r.session ?? "")}>同一会话 · {r.session}</Button>}
                  {r.item && <Button size="sm" variant="secondary" onClick={() => setFilter(r.item ?? "")}>同一条目 · {r.item}</Button>}
                  {r.resource && <Button size="sm" variant="secondary" onClick={() => setFilter(r.resource ?? "")}>同一片源 · {r.resource}</Button>}
                </div>
              </div>
            </details>
          ))}
        </div>
      </div>}
    </Card>
  );
}
