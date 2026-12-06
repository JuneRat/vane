import { useState } from "react";
import { useConsole } from "../lib/console";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { Card } from "../components/ui/Card";
import { Button } from "../components/ui/Button";
import { Badge, type Tone } from "../components/ui/Badge";
import { EmptyState } from "../components/ui/EmptyState";
import { Field, Input, Select, HelpTip } from "../components/ui/FormControls";
import { date } from "../lib/format";
import { parseRoute } from "../lib/router";
import { Pause, Play, RotateCcw, ScrollText, Search } from "lucide-react";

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
  sources: {
    node_id: string;
    local: boolean;
    stale: boolean;
    capacity: number;
    last_report_at: string | null;
  }[];
};

const tones: Record<LogEntry["level"], Tone> = {
  TRACE: "neutral",
  DEBUG: "neutral",
  INFO: "info",
  WARN: "warn",
  ERROR: "danger",
};

const actions: Record<string, string> = {
  redirect: "302 直链",
  origin: "普通回源",
  transcode: "转码回源",
  resolve: "取链失败",
  reject: "请求拒绝",
};

export function LogsPage() {
  const { call, seconds } = useConsole();
  const [filters, setFilters] = useState(() => {
    const q = parseRoute().query;
    return {
      kind: ["service", "playback"].includes(q.get("kind") || "")
        ? q.get("kind")!
        : "",
      level: ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"].includes(
        q.get("level") || "",
      )
        ? q.get("level")!
        : "",
      node_id: q.get("node_id") || "",
      q: (q.get("q") || "").slice(0, 128),
    };
  });
  const [draft, setDraft] = useState(filters.q);
  const [paused, setPaused] = useState(false);
  const [cursors, setCursors] = useState<string[]>([""]);
  const before = cursors.at(-1) || "";
  const params = new URLSearchParams(
    Object.entries({ ...filters, before, limit: "100" }).filter(([, v]) => v),
  );
  const query = usePollingQuery<LogPage>(
    call,
    "/api/v1/logs?" + params,
    paused || before ? 0 : seconds,
  );
  const change = (key: keyof typeof filters, value: string) => {
    setFilters((f) => ({ ...f, [key]: value }));
    setCursors([""]);
  };
  const sources = query.data?.sources ?? [];

  return (
    <Card
      flush
      title={
        <span className="inline-flex items-center gap-1.5">
          实时服务与播放日志
          <HelpTip text="内存有界脱敏日志（本机最近 2000 条、每独立代理 200 条），重启重置；绝不包含凭据与完整直链。" />
        </span>
      }
      description={
        query.at
          ? `最新在前 · 读取于 ${date(query.at)} · 每页最多 100 条`
          : "查看服务事件、302 直链与回源访问记录"
      }
      actions={
        <Button
          variant="secondary"
          size="sm"
          onClick={() => setPaused((v) => !v)}
        >
          {paused ? <Play size={12} /> : <Pause size={12} />}
          {paused ? "恢复刷新" : "暂停"}
        </Button>
      }
    >
      <div className="space-y-3 border-b border-line px-4 py-3.5">
        <form
          className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-[1fr_1fr_1fr_1.5fr_auto]"
          onSubmit={(e) => {
            e.preventDefault();
            change("q", draft.trim());
          }}
        >
          <Field>
            <Select
              aria-label="日志类型"
              value={filters.kind}
              onChange={(e) => change("kind", e.target.value)}
            >
              <option value="">全部类型</option>
              <option value="playback">播放访问</option>
              <option value="service">服务日志</option>
            </Select>
          </Field>
          <Field>
            <Select
              aria-label="最低级别"
              value={filters.level}
              onChange={(e) => change("level", e.target.value)}
            >
              <option value="">全部级别</option>
              <option value="INFO">INFO 及以上</option>
              <option value="WARN">WARN 及以上</option>
              <option value="ERROR">ERROR</option>
              <option value="DEBUG">DEBUG 及以上</option>
              <option value="TRACE">TRACE</option>
            </Select>
          </Field>
          <Field>
            <Select
              aria-label="日志节点"
              value={filters.node_id}
              onChange={(e) => change("node_id", e.target.value)}
            >
              <option value="">全部节点</option>
              {filters.node_id &&
                !sources.some((s) => s.node_id === filters.node_id) && (
                  <option value={filters.node_id}>{filters.node_id}</option>
                )}
              {sources.map((s) => (
                <option key={s.node_id} value={s.node_id}>
                  {s.node_id}
                  {s.local ? "（本机）" : s.stale ? "（超时）" : ""}
                </option>
              ))}
            </Select>
          </Field>
          <div className="flex items-center gap-1.5">
            <Input
              aria-label="关键词"
              type="search"
              maxLength={128}
              className="font-mono"
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              placeholder="如 direct_play、status=302"
            />
            <Button variant="secondary" size="icon" type="submit" aria-label="搜索日志">
              <Search size={14} />
            </Button>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => {
              setFilters({ kind: "", level: "", node_id: "", q: "" });
              setDraft("");
              setCursors([""]);
            }}
          >
            <RotateCcw size={12} />
            重置
          </Button>
        </form>

        {sources.filter((s) => !s.local).length > 0 && (
          <div className="flex flex-wrap gap-2">
            {sources
              .filter((s) => !s.local)
              .map((s) => (
                <Badge key={s.node_id} tone={s.stale ? "warn" : "neutral"} dot>
                  {s.node_id} · {s.stale ? "上报超时" : date(s.last_report_at)}
                </Badge>
              ))}
          </div>
        )}
      </div>

      {query.error && (
        <p role="alert" className="mx-4 mt-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          日志读取失败，已有内容可能过期：{query.error}
        </p>
      )}

      {query.loading && !query.data ? (
        <p role="status" className="px-4 py-8 text-center text-xs text-muted">
          正在读取日志…
        </p>
      ) : query.data?.items.length === 0 ? (
        <EmptyState
          icon={ScrollText}
          title="没有符合条件的日志"
          description="可放宽筛选条件，或稍后刷新查看新产生的访问记录。"
        />
      ) : (
        <ol
          aria-label="日志列表"
          className="divide-y divide-line font-mono text-xs"
        >
          {query.data?.items.map((entry) => (
            <li
              key={entry.node_id + ":" + entry.id}
              className="space-y-1 px-4 py-2.5 transition-colors hover:bg-subtle/45"
            >
              <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted">
                <time dateTime={entry.at} className="tabular-nums">
                  {date(entry.at)}
                </time>
                <Badge tone={tones[entry.level]}>{entry.level}</Badge>
                <Badge tone="neutral">
                  {entry.kind === "playback" ? "播放" : "服务"}
                </Badge>
                {entry.fields.action && (
                  <Badge
                    tone={entry.fields.action === "redirect" ? "good" : "neutral"}
                  >
                    {actions[entry.fields.action] ?? entry.fields.action}
                  </Badge>
                )}
                <span className="truncate text-muted">
                  {entry.node_id} · {entry.target}
                </span>
              </div>
              <p className="font-sans text-[13px] text-ink wrap-anywhere">
                {entry.message === "service event (unreviewed message omitted)"
                  ? "服务事件（动态消息已省略）"
                  : entry.message}
              </p>
              {Object.keys(entry.fields).length > 0 && (
                <p className="text-[11px] leading-relaxed text-muted wrap-anywhere">
                  {Object.entries(entry.fields)
                    .map(([key, value]) => `${key}=${value}`)
                    .join("  ")}
                  {entry.omitted_fields > 0
                    ? `  (+${entry.omitted_fields} 已省略)`
                    : ""}
                </p>
              )}
            </li>
          ))}
        </ol>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line px-4 py-3 text-xs text-muted">
        <span>
          {before
            ? "查看较早日志（自动刷新暂停）"
            : paused || !seconds
              ? "自动刷新已暂停"
              : `每 ${seconds}s 自动刷新`}
        </span>
        <div className="flex items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            disabled={cursors.length === 1}
            onClick={() => setCursors((v) => v.slice(0, -1))}
          >
            上一页
          </Button>
          <Button
            variant="secondary"
            size="sm"
            disabled={!query.data?.next_before || query.loading}
            onClick={() => {
              if (query.data?.next_before)
                setCursors((v) => [...v, query.data!.next_before!]);
            }}
          >
            更早日志
          </Button>
          {cursors.length > 1 && (
            <Button variant="ghost" size="sm" onClick={() => setCursors([""])}>
              回到最新
            </Button>
          )}
        </div>
      </div>
    </Card>
  );
}
