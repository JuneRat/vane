import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Card } from "../ui/Card";
import { HelpTip } from "../ui/FormControls";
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
  call,
  seconds,
  serverId,
  taskId,
  tasks = [],
  servers = [],
  title = "播放分流观测",
}: {
  call: Call;
  seconds: number;
  serverId?: string;
  taskId?: string;
  tasks?: Task[];
  servers?: Server[];
  title?: string;
}) {
  const query = usePollingQuery<{ items: Row[] }>(
    call,
    "/api/v1/playback-stats",
    seconds,
  );
  const rows = (query.data?.items ?? []).filter(
    (r) =>
      (!serverId || r.server_id === serverId) &&
      (!taskId || r.task_id === taskId),
  );
  const total = rows.reduce(
    (s, r) => ({
      redirects: s.redirects + BigInt(r.redirects),
      origins: s.origins + BigInt(r.origins),
      transcodes: s.transcodes + BigInt(r.transcodes),
    }),
    { redirects: 0n, origins: 0n, transcodes: 0n },
  );
  const all = total.redirects + total.origins + total.transcodes;
  const ratio = (n: bigint) =>
    all ? `${Number((n * 1000n + all / 2n) / all) / 10}%` : "—";

  const metrics = [
    { label: "302 直链命中", count: total.redirects, pct: ratio(total.redirects), dot: "bg-good" },
    { label: "策略 / HEAD 回源", count: total.origins, pct: ratio(total.origins), dot: "bg-info" },
    { label: "转码回源", count: total.transcodes, pct: ratio(total.transcodes), dot: "bg-warn" },
  ];

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-1.5">
          {title}
          <HelpTip text="统计成功的播放入口请求（含 Range 与下载，不是播放人数）。各节点自启动累计，重启重置，离线节点 90 秒后退出统计。" />
        </span>
      }
    >
      {query.error && (
        <p role="alert" className="mb-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          统计刷新失败：{query.error}
        </p>
      )}
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
        {metrics.map((m) => (
          <div key={m.label} className="rounded-lg border border-line bg-subtle/40 px-3 py-2.5">
            <div className="flex items-center gap-1.5 text-[11px] text-muted">
              <span className={`size-1.5 rounded-full ${m.dot}`} aria-hidden="true" />
              <span className="truncate">{m.label}</span>
            </div>
            <div className="mt-1.5 flex items-baseline gap-2">
              <span className="font-mono text-lg font-semibold tracking-tight text-ink tabular-nums">
                {String(m.count)}
              </span>
              <span className="font-mono text-[11px] text-muted tabular-nums">
                {m.pct}
              </span>
            </div>
          </div>
        ))}
      </div>

      {rows.length > 0 && (
        <div className="mt-3.5 divide-y divide-line border-t border-line">
          {rows.map((r) => (
            <div
              className="flex flex-wrap items-center justify-between gap-2 py-2 text-xs"
              key={`${r.node_id}:${r.server_id}:${r.task_id}`}
            >
              <span className="min-w-0 text-secondary wrap-anywhere">
                <code className="font-mono text-[11px] text-muted">{r.node_id}</code>
                {" · "}
                {servers.find((s) => s.id === r.server_id)?.name || r.server_id}
                {" · "}
                {tasks.find((t) => t.id === r.task_id)?.name ||
                  (r.task_id ? `任务 ${r.task_id}` : "未知任务")}
              </span>
              <span className="shrink-0 font-mono text-[11px] text-muted tabular-nums">
                302 {r.redirects} / 回源 {r.origins} / 转码 {r.transcodes}
              </span>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}
