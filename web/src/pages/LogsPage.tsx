import { useState } from "react";
import { useConsole } from "../lib/console";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { Card } from "../components/ui/Card";
import { Button } from "../components/ui/Button";
import { Badge, type Tone } from "../components/ui/Badge";
import { Field, Input, Select } from "../components/ui/FormControls";
import { date } from "../lib/format";
import { parseRoute } from "../lib/router";

type LogEntry = {
  id: string;
  node_id: string;
  at: string;
  level: "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR";
  kind: "service" | "playback";
  target: string;
  message: string;
  fields: Record<string, string>;
  omitted_fields: number;
};
type LogPage = {
  items: LogEntry[];
  next_before: string | null;
  scope: "recent_memory";
  sources: { node_id: string; local: boolean; stale: boolean; capacity: number; last_report_at: string | null }[];
};
const tones: Record<LogEntry["level"], Tone> = {
  TRACE: "neutral", DEBUG: "neutral", INFO: "info", WARN: "warn", ERROR: "danger",
};
const actions: Record<string, string> = {
  redirect: "302 直链", origin: "普通回源", transcode: "转码回源", resolve: "取链失败", reject: "请求拒绝",
};

export function LogsPage() {
  const { call, seconds } = useConsole();
  const [filters, setFilters] = useState(() => {
    const q = parseRoute().query;
    return {
      kind: ["service", "playback"].includes(q.get("kind") || "") ? q.get("kind")! : "",
      level: ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"].includes(q.get("level") || "") ? q.get("level")! : "",
      node_id: q.get("node_id") || "", q: (q.get("q") || "").slice(0, 128),
    };
  });
  const [draft, setDraft] = useState(filters.q);
  const [paused, setPaused] = useState(false);
  const [cursors, setCursors] = useState<string[]>([""]);
  const before = cursors.at(-1) || "";
  const params = new URLSearchParams(Object.entries({ ...filters, before, limit: "100" }).filter(([,v]) => v));
  const query = usePollingQuery<LogPage>(call, "/api/v1/logs?" + params, paused || before ? 0 : seconds);
  const change = (key: keyof typeof filters, value: string) => {
    setFilters((f) => ({ ...f, [key]: value }));
    setCursors([""]);
  };
  const sources = query.data?.sources ?? [];
  return (
    <>
      <Card title="服务与播放日志" description="查看服务事件、302 直链与回源请求；同步任务的执行历史请到「运行记录」。"
        actions={<Button variant="secondary" onClick={() => setPaused((v) => !v)}>{paused ? "恢复自动刷新" : "暂停自动刷新"}</Button>}>
        <form className="grid grid-cols-1 items-end gap-3 md:grid-cols-2 lg:grid-cols-4" onSubmit={(e) => { e.preventDefault(); change("q", draft.trim()); }}>
          <Field>日志类型<Select aria-label="日志类型" value={filters.kind} onChange={(e) => change("kind", e.target.value)}>
            <option value="">全部日志</option><option value="service">服务日志</option><option value="playback">播放访问</option>
          </Select></Field>
          <Field>最低级别<Select aria-label="最低级别" value={filters.level} onChange={(e) => change("level", e.target.value)}>
            <option value="">全部级别</option><option value="TRACE">TRACE</option><option value="DEBUG">DEBUG 及以上</option><option value="INFO">INFO 及以上</option><option value="WARN">WARN 及以上</option><option value="ERROR">ERROR</option>
          </Select></Field>
          <Field>日志节点<Select aria-label="日志节点" value={filters.node_id} onChange={(e) => change("node_id", e.target.value)}>
            <option value="">全部节点</option>
            {filters.node_id && !sources.some((s) => s.node_id === filters.node_id) && <option value={filters.node_id}>{filters.node_id}</option>}
            {sources.map((s) => <option key={s.node_id} value={s.node_id}>{s.node_id}{s.local ? "（本机）" : s.stale ? "（上报超时）" : ""}</option>)}
          </Select></Field>
          <Field>关键词<Input aria-label="关键词" type="search" maxLength={128} value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="如 direct_play、status=302" /></Field>
          <div className="flex flex-wrap gap-2 md:col-span-2 lg:col-span-4">
            <Button type="submit">搜索日志</Button>
            <Button type="button" variant="secondary" onClick={() => { setFilters({ kind: "", level: "", node_id: "", q: "" }); setDraft(""); setCursors([""]); }}>重置筛选</Button>
            <span className="self-center text-xs text-muted">{before ? "正在查看较早日志，自动刷新暂停" : paused || !seconds ? "自动刷新已暂停，可手动刷新" : `每 ${seconds} 秒刷新最近日志`}</span>
          </div>
        </form>
        <p className="mt-4 text-xs leading-relaxed text-muted">本机保留最近 2,000 条，各独立代理显示最近上报的 200 条；容量满时淘汰旧记录，重启后重新收集。这里只显示已脱敏的 Vane 日志，采集级别受服务日志配置控制。</p>
        {sources.filter((s) => !s.local).map((s) => <p key={s.node_id} className="mt-2 wrap-anywhere text-xs text-muted">
          <Badge tone={s.stale ? "warn" : "neutral"}>{s.stale ? "上报超时，内容可能过期" : "代理日志"}</Badge> {s.node_id} · 最近上报：{s.last_report_at ? date(s.last_report_at) : "—"}
        </p>)}
      </Card>
      <Card title="日志列表" description={query.at ? `读取于 ${date(query.at)} · 最新在前 · 每页最多 100 条` : "最新在前 · 每页最多 100 条"}>
        {query.error && <p role="alert" className="mb-3 text-sm text-warn">日志读取失败，已有内容可能过期：{query.error}</p>}
        {query.loading && !query.data && <p role="status" className="text-sm text-muted">正在读取日志…</p>}
        {query.data?.items.length === 0 && <p role="status" className="text-sm text-muted">当前缓存没有符合条件的日志。可调整筛选或在操作后刷新；较早日志可能已被淘汰。</p>}
        <ol aria-label="日志列表" className="divide-y divide-line">
          {query.data?.items.map((entry) => (
            <li key={entry.node_id + ":" + entry.id} className="min-w-0 py-4 first:pt-0 last:pb-0">
              <div className="mb-2 flex flex-wrap items-center gap-2 text-xs text-muted">
                <time dateTime={entry.at}>{date(entry.at)}</time>
                <Badge tone={tones[entry.level]}>{entry.level}</Badge>
                <Badge>{entry.kind === "playback" ? "播放访问" : "服务日志"}</Badge>
                {entry.fields.action && <Badge tone={entry.fields.action === "redirect" ? "good" : "neutral"}>{actions[entry.fields.action] ?? entry.fields.action}</Badge>}
                <span className="wrap-anywhere">{entry.node_id} · {entry.target}</span>
              </div>
              <p className="whitespace-pre-wrap wrap-anywhere font-mono text-sm">{entry.message === "service event (unreviewed message omitted)" ? "服务事件（动态消息已省略）" : entry.message}</p>
              {Object.keys(entry.fields).length > 0 && <p className="mt-2 whitespace-pre-wrap wrap-anywhere font-mono text-xs text-muted">{Object.entries(entry.fields).map(([key,value]) => `${key}=${value}`).join("  ")}</p>}
              {entry.omitted_fields > 0 && <small className="mt-1 block text-xs text-muted">已省略 {entry.omitted_fields} 个未公开字段</small>}
            </li>
          ))}
        </ol>
        <div className="mt-5 flex flex-wrap gap-2">
          <Button variant="secondary" disabled={cursors.length === 1} onClick={() => setCursors((v) => v.slice(0, -1))}>上一页日志</Button>
          <Button variant="secondary" disabled={!query.data?.next_before || query.loading} onClick={() => { if (query.data?.next_before) setCursors((v) => [...v, query.data!.next_before!]); }}>更早日志</Button>
          <Button variant="secondary" onClick={() => { if (before) setCursors([""]); else void query.reload(); }}>回到最新日志</Button>
        </div>
      </Card>
    </>
  );
}
