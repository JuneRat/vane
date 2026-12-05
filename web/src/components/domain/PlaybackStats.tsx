import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Card } from "../ui/Card";
import { DataList } from "../ui/DataList";
import type { Call, Task, Server } from "../../api";
type Row = {
  node_id: string;
  server_id: string;
  task_id: string | null;
  redirects: string;
  origins: string;
  transcodes: string;
};
export function PlaybackStats({
  call, seconds, serverId, taskId, tasks = [], servers = [],
}: { call: Call; seconds: number; serverId?: string; taskId?: string; tasks?: Task[]; servers?: Server[] }) {
  const query = usePollingQuery<{ items: Row[] }>(call, "/api/v1/playback-stats", seconds);
  const rows = (query.data?.items ?? []).filter(
    (r) => (!serverId || r.server_id === serverId) && (!taskId || r.task_id === taskId),
  );
  const total = rows.reduce((s, r) => ({
    redirects: s.redirects + BigInt(r.redirects),
    origins: s.origins + BigInt(r.origins),
    transcodes: s.transcodes + BigInt(r.transcodes),
  }), { redirects: 0n, origins: 0n, transcodes: 0n });
  const all = total.redirects + total.origins + total.transcodes;
  const ratio = (n: bigint) => all ? `${Number((n * 1000n + all / 2n) / all) / 10}%` : "—";
  return (
    <Card title="播放分流观测">
      {query.error && <p role="alert">统计刷新失败：{query.error}</p>}
      <DataList items={[
        ["302 直链命中", `${total.redirects} · ${ratio(total.redirects)}`],
        ["策略/HEAD 回源", `${total.origins} · ${ratio(total.origins)}`],
        ["转码回源", `${total.transcodes} · ${ratio(total.transcodes)}`],
      ]} />
      <small className="block text-xs text-muted">
        统计成功的播放入口请求，包含 Range 与下载请求；不是播放人数。各节点自启动累计，重启后重置，离线节点 90 秒后退出统计。未知任务单独归类，不记录直链。
      </small>
      {rows.map((r) => (
        <p className="my-2 wrap-anywhere text-xs text-muted" key={`${r.node_id}:${r.server_id}:${r.task_id}`}>
          {r.node_id} · {servers.find((s) => s.id === r.server_id)?.name || `媒体服务器 ${r.server_id}`} · 任务 {tasks.find((t) => t.id === r.task_id)?.name || (r.task_id ? `名称未知（${r.task_id}）` : "未知")} · 302 {r.redirects} / 回源 {r.origins} / 转码 {r.transcodes}
        </p>
      ))}
    </Card>
  );
}
