import { useState } from "react";
import type { PlaybackFailure, PlaybackFailurePage, PlaybackFailureStage, Server, Task } from "../api";
import { Button, ButtonLink } from "../components/ui/Button";
import { Badge } from "../components/ui/Badge";
import { Card } from "../components/ui/Card";
import { Field, Select } from "../components/ui/FormControls";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useConsole } from "../lib/console";
import { date } from "../lib/format";
import { href, parseRoute } from "../lib/router";

const stages: Record<PlaybackFailureStage, { label: string; advice: string }> = {
  authorization: { label: "身份与权限", advice: "检查客户端登录状态、用户媒体库权限，以及反代是否保留认证信息。上游校验异常时也需检查媒体服务器连接。" },
  routing: { label: "媒体服务器路由", advice: "检查请求 Host、监听端口与已启用媒体服务器的路由配置。" },
  scope: { label: "任务与来源范围", advice: "核对媒体服务器绑定的任务。内部取链还需检查来源 CIDR、resolver Host 与隔离设置。" },
  mapping: { label: "文件映射", advice: "核对托管文件状态、媒体服务器路径映射及媒体库扫描结果；在文件管理中选择需要检查或修复的文件。" },
  quota: { label: "限流与配额", advice: "检查发生限流的服务及账号播放配额、冷却状态，等待恢复后再试，避免连续重复请求。" },
  upstream: { label: "上游请求", advice: "检查媒体服务器连接、账号授权和相关服务日志。当前记录未必能区分具体上游故障。" },
  response: { label: "直链响应", advice: "检查直链响应及域名改写配置，保留现有 URL 校验与权限保护。" },
  unknown: { label: "未分类", advice: "查看相关日志和部署自检；现有记录没有足够信息确认失败阶段。" },
};
const reasons: Record<string, string> = {
  missing_token: "播放请求缺少有效用户凭据", invalid_token: "播放用户凭据无法验证",
  authorization_lookup: "用户权限校验未通过或无法完成", policy_user_lookup: "无法确认分流规则使用的媒体用户",
  unknown_server: "没有匹配到可用媒体服务器", resolver_scope: "内部解析来源或范围未通过校验",
  empty_scope: "媒体服务器没有可用任务范围", task_scope: "文件不在媒体服务器授权任务范围内",
  invalid_path: "播放路径无效", file_not_found: "文件未找到、非活跃或不可见", ambiguous_file: "文件映射存在多个候选",
  link_rate_limited: "取链受到限流或冷却限制", resolver_upstream: "取链上游请求未完成",
  invalid_redirect: "直链响应未通过验证", invalid_rewrite: "直链改写结果未通过验证",
  internal_resolve: "内部取链请求失败", unmanaged_source: "非托管媒体回源失败",
  streaming_manifest: "播放清单回源失败", progressive_transcode: "转码回源失败",
  head_passthrough: "HEAD 回源失败", playback_policy: "播放策略回源失败",
};
const kinds: Record<string, string> = { stream: "流媒体", download: "下载", manifest: "播放清单", resolve: "取链" };
function initialFilters() {
  const q = parseRoute().query;
  return {
    minutes: ["15", "60", "1440"].includes(q.get("minutes") || "") ? q.get("minutes")! : "60",
    node_id: q.get("node_id") || "", server_id: q.get("server_id") || "", task_id: q.get("task_id") || "",
    stage: Object.hasOwn(stages, q.get("stage") || "") ? q.get("stage")! : "",
    listener: ["client", "internal"].includes(q.get("listener") || "") ? q.get("listener")! : "",
    status: /^[45]\d{2}$/.test(q.get("status") || "") ? q.get("status")! : "",
  };
}

export function PlaybackFailuresPage() {
  const { call, seconds } = useConsole();
  const [filters, setFilters] = useState(initialFilters);
  const [paused, setPaused] = useState(false);
  const [cursors, setCursors] = useState<string[]>([""]);
  const before = cursors.at(-1) || "";
  const params = new URLSearchParams(Object.entries({ ...filters, before, limit: "50" }).filter(([, value]) => value));
  const query = usePollingQuery<PlaybackFailurePage>(call, "/api/v1/playback-failures?" + params, paused || before ? 0 : seconds);
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const servers = usePollingQuery<Server[]>(call, "/api/v1/media-servers");
  const change = (key: keyof typeof filters, value: string) => {
    setFilters((old) => ({ ...old, [key]: value }));
    setCursors([""]);
  };
  const data = query.data;
  const sources = data?.sources ?? [];
  const stale = sources.filter((s) => s.stale && (!filters.node_id || s.node_id === filters.node_id));
  return <>
    <Card title="播放失败诊断" description="集中查看 Vane 已记录的失败请求，按节点、媒体服务器、任务和阶段定位。"
      actions={<div className="flex flex-wrap gap-2">
        <Button variant="secondary" loading={query.loading} onClick={() => { if (before) setCursors([""]); else void query.reload(); }}>刷新诊断</Button>
        <Button variant="secondary" onClick={() => setPaused((v) => !v)}>{paused ? "恢复自动刷新" : "暂停自动刷新"}</Button>
      </div>}>
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        {([
          ["缓存失败请求", data?.summary.failures], ["涉及节点", data?.summary.affected_nodes],
          ["涉及媒体服务器", data?.summary.affected_servers], ["涉及同步任务", data?.summary.affected_tasks],
        ] as const).map(([label, value]) => <div key={label} className="min-w-0 rounded-lg border border-line p-3">
          <p className="text-xs text-muted">{label}</p><p className="mt-1 text-2xl font-semibold tabular-nums">{value ?? "—"}</p>
        </div>)}
      </div>
      <details className="mt-3 text-sm">
        <summary className="cursor-pointer text-muted focus-visible:outline-2 focus-visible:outline-accent">统计范围与限制说明</summary>
      <p className="mt-2 text-sm leading-relaxed text-muted">统计只涵盖当前时间窗口和筛选条件内仍在缓存的 HTTP 4xx/5xx 请求。它不代表完整历史或播放失败率。内部取链还可能来自预热、探测或媒体服务器转码。</p>
      <p className="mt-2 text-sm leading-relaxed text-muted">Vane 发出 302 后，播放器直接访问 CDN；后续 CDN 拒绝、缓冲与解码问题需要客户端日志确认。这里的耗时只到响应头就绪。</p>
      <p className="mt-2 text-xs text-muted">本机最近 2,000 条日志，各独立代理最近上报 200 条；满额淘汰，重启清空，采集受日志级别控制。缓存为空不等于所有播放正常。</p>
      {data && <p className="mt-2 text-xs text-muted">窗口：{date(data.window_start)} — {date(data.as_of)} · 最新匹配失败：{date(data.summary.latest_at)}</p>}
      </details>
    </Card>
    <Card title="筛选失败请求">
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <Field>时间窗口<Select aria-label="诊断时间窗口" value={filters.minutes} onChange={(e) => change("minutes", e.target.value)}>
          <option value="15">最近 15 分钟</option><option value="60">最近 1 小时</option><option value="1440">最近 24 小时</option>
        </Select></Field>
        <Field>请求入口<Select aria-label="诊断请求入口" value={filters.listener} onChange={(e) => change("listener", e.target.value)}>
          <option value="">全部入口</option><option value="client">客户端播放入口</option><option value="internal">内部取链入口</option>
        </Select></Field>
        <Field>代理节点<Select aria-label="诊断代理节点" value={filters.node_id} onChange={(e) => change("node_id", e.target.value)}>
          <option value="">全部节点</option>
          {filters.node_id && !sources.some((s) => s.node_id === filters.node_id) && <option value={filters.node_id}>{filters.node_id}（暂无缓存）</option>}
          {sources.map((s) => <option key={s.node_id} value={s.node_id}>{s.node_id}{s.local ? "（本机）" : s.stale ? "（上报超时）" : ""}</option>)}
        </Select></Field>
        <Field>媒体服务器<Select aria-label="诊断媒体服务器" value={filters.server_id} onChange={(e) => change("server_id", e.target.value)}>
          <option value="">全部媒体服务器</option>
          {filters.server_id && !servers.data?.some((s) => s.id === filters.server_id) && <option value={filters.server_id}>{filters.server_id}（名称未知）</option>}
          {servers.data?.map((s) => <option key={s.id} value={s.id}>{s.name}{s.enabled ? "" : "（已停用）"}</option>)}
        </Select></Field>
        <Field>同步任务<Select aria-label="诊断同步任务" value={filters.task_id} onChange={(e) => change("task_id", e.target.value)}>
          <option value="">全部任务</option>
          {filters.task_id && !tasks.data?.some((t) => t.id === filters.task_id) && <option value={filters.task_id}>{filters.task_id}（名称未知）</option>}
          {tasks.data?.map((t) => <option key={t.id} value={t.id}>{t.name}{t.enabled ? "" : "（已停用）"}</option>)}
        </Select></Field>
        <Field>失败阶段<Select aria-label="诊断失败阶段" value={filters.stage} onChange={(e) => change("stage", e.target.value)}>
          <option value="">全部阶段</option>
          {Object.entries(stages).map(([value, info]) => <option key={value} value={value}>{info.label}</option>)}
        </Select></Field>
        <Field>HTTP 状态<Select aria-label="诊断 HTTP 状态" value={filters.status} onChange={(e) => change("status", e.target.value)}>
          <option value="">全部失败状态</option>
          {Array.from(new Set(["400", "401", "403", "404", "405", "429", "500", "502", "503", "504", filters.status, ...Object.keys(data?.summary.by_status ?? {})].filter(Boolean))).sort().map((s) => <option key={s} value={s}>{s}</option>)}
        </Select></Field>
      </div>
      <div className="mt-4 flex flex-wrap items-center gap-2">
        <Button variant="secondary" onClick={() => { setFilters({ minutes: "60", node_id: "", server_id: "", task_id: "", stage: "", listener: "", status: "" }); setCursors([""]); }}>重置诊断筛选</Button>
        <ButtonLink href={href("logs", { kind: "playback", node_id: filters.node_id })}>查看播放日志</ButtonLink>
        <span className="text-xs text-muted">{before ? "查看较早请求，自动刷新暂停" : paused || !seconds ? "自动刷新已暂停" : `每 ${seconds} 秒刷新缓存`}</span>
      </div>
      {tasks.error || servers.error ? <p role="alert" className="mt-3 text-sm text-warn">关联名称读取失败；可根据日志中的 ID 核对，部分关联入口暂不可用。</p> : null}
      {data && <div className="mt-4 flex flex-wrap gap-2" aria-label="失败阶段汇总">
        {(Object.entries(data.summary.by_stage) as [PlaybackFailureStage, number][]).map(([stage, count]) => <Button key={stage} variant={filters.stage === stage ? "primary" : "secondary"} aria-pressed={filters.stage === stage} onClick={() => change("stage", filters.stage === stage ? "" : stage)}>{(stages[stage] ?? stages.unknown).label}（{count}）</Button>)}
      </div>}
    </Card>
    <Card title="近期失败请求" description="最新在前，每页最多 50 条；重复 Range 请求按请求分别记录。">
      {query.error && <p role="alert" className="mb-3 text-sm text-warn">诊断读取失败，已有结果可能过期：{query.error}</p>}
      {stale.map((s) => <p role="status" key={s.node_id} className="mb-3 wrap-anywhere text-sm text-warn">节点 {s.node_id} 上报超时，结果可能不完整。最近上报：{date(s.last_report_at)}</p>)}
      {query.loading && !data && <p role="status" className="text-muted">正在读取失败请求…</p>}
      {data?.items.length === 0 && <p role="status" className="py-4 text-muted">缓存中暂无符合条件的失败请求。较早记录可能已淘汰，实际播放结果仍需客户端确认。</p>}
      <ol aria-label="近期失败请求" className="divide-y divide-line">
        {data?.items.map((row) => <FailureRow key={row.node_id + ":" + row.id} row={row}
          task={tasks.error ? undefined : tasks.data?.find((t) => t.id === row.task_id)} server={servers.error ? undefined : servers.data?.find((s) => s.id === row.server_id)} />)}
      </ol>
      <div className="mt-4 flex flex-wrap gap-2">
        <Button variant="secondary" disabled={cursors.length === 1} onClick={() => setCursors((v) => v.slice(0, -1))}>上一页失败</Button>
        <Button variant="secondary" disabled={!data?.next_before || query.loading} onClick={() => { if (data?.next_before) setCursors((v) => [...v, data.next_before!]); }}>更早失败</Button>
        <Button variant="secondary" onClick={() => { if (before) setCursors([""]); else void query.reload(); }}>回到最新失败</Button>
      </div>
    </Card>
  </>;
}

function FailureRow({ row, server, task }: { row: PlaybackFailure; server?: Server; task?: Task }) {
  const stage = stages[row.stage] ?? stages.unknown;
  const logQuery = row.task_id ? `task_id=${row.task_id}` : row.server_id ? `server_id=${row.server_id}` : row.reason ? `reason=${row.reason}` : `status=${row.status}`;
  return <li className="min-w-0 py-4 first:pt-0 last:pb-0">
    <div className="flex flex-wrap items-center gap-2 text-xs text-muted">
      <Badge tone="danger">HTTP {row.status}</Badge><Badge>{stage.label}</Badge>
      <span>{row.listener === "client" ? "客户端播放入口" : row.listener === "internal" ? "内部取链入口" : "入口未记录"}</span>
      <time dateTime={row.at}>{date(row.at)}</time>
    </div>
    <p className="mt-3 text-sm font-semibold">{row.reason ? reasons[row.reason] ?? "失败原因未分类" : "失败原因未记录"}</p>
    <dl className="mt-3 grid grid-cols-1 gap-2 text-sm md:grid-cols-2">
      <div className="min-w-0"><dt className="text-xs text-muted">媒体服务器</dt><dd className="wrap-anywhere">{server?.name || (row.server_id ? `名称未知（${row.server_id}）` : "未关联媒体服务器")}</dd></div>
      <div className="min-w-0"><dt className="text-xs text-muted">同步任务</dt><dd className="wrap-anywhere">{task?.name || (row.task_id ? `名称未知（${row.task_id}）` : "未关联同步任务")}</dd></div>
    </dl>
    <p className="mt-2 wrap-anywhere text-xs text-muted">节点 {row.node_id} · {row.method ?? "方法未记录"} · {row.kind ? kinds[row.kind] ?? "请求类型未分类" : "请求类型未记录"} · 响应头耗时 {row.elapsed_ms === null ? "未记录" : `${row.elapsed_ms.toFixed(1)} ms`}</p>
    <p className="mt-3 text-sm leading-relaxed text-muted">建议：{stage.advice}</p>
    <div className="mt-3 flex flex-wrap gap-2">
      <ButtonLink href={href("logs", { kind: "playback", node_id: row.node_id, q: logQuery })}>查看相关日志</ButtonLink>
      {task && server && <ButtonLink href={href("operations", { task_id: task.id, media_server_id: server.id })}>进入部署自检</ButtonLink>}
      {task && <ButtonLink href={href("files", { task_id: task.id })}>文件检查与修复</ButtonLink>}
      {server && <ButtonLink href={href("servers/" + server.id)}>媒体服务器设置</ButtonLink>}
    </div>
  </li>;
}
