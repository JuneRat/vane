import { FileDrawer, type FileTarget } from "../components/domain/FileDrawer";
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
  category?: keyof typeof categories;
  title?: string | null;
  summary?: string;
  repeats?: number;
  target: string;
  message: string;
  fields: Record<string, string>;
  omitted_fields: number;
};

export type LogPage = {
  items: LogEntry[];
  next_before: string | null;
  scope: "recent_memory" | "local_archive";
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

const categories = {
  playback: "播放",
  prewarm: "预热",
  library: "入库",
  cloud: "网盘",
  system: "系统",
} as const;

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

      q: (q.get("q") || "").slice(0, 128),
    };
  });
  const [grouped, setGrouped] = useState(true);
  const [draft, setDraft] = useState(filters.q);
  const [file, openFile] = useState<FileTarget | null>(null);
  const [paused, setPaused] = useState(false);
  const [cursors, setCursors] = useState<string[]>([""]);
  const before = cursors.at(-1) || "";
  const params = new URLSearchParams(
    Object.entries({
      ...filters,
      kind: filters.kind === "service" ? "service" : "",
      category: filters.kind === "service" ? "" : filters.kind,
      grouped: String(grouped),
      before,
      limit: "100",
    }).filter(([, v]) => v),
  );
  const query = usePollingQuery<LogPage>(
    call,
    "/api/v1/logs?" + params,
    paused || before || file ? 0 : seconds,
  );
  const change = (key: keyof typeof filters, value: string) => {
    setFilters((f) => ({ ...f, [key]: value }));
    setCursors([""]);
  };


  return (
    <Card
      flush
      title={
        <span className="inline-flex items-center gap-1.5">
          实时服务与播放日志
          <HelpTip text="本机最多保留 7 天、最近 2000 条。片名来自当前托管文件名。相同影片和请求条件下，30 秒内的重复成功请求可合并，显示最近一次耗时。302 仅表示已返回跳转。" />
        </span>
      }
      description={
        query.at
          ? `最新在前 · 读取于 ${date(query.at)} · ${query.data?.scope === "local_archive" ? "本地保存 · 最长 7 天" : "当前使用内存"}`
          : "查看入库、预热、播放和异常记录"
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
          className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-[1fr_1fr_2fr_auto]"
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
              {Object.entries(categories).map(([key, label]) => (
                <option key={key} value={key}>{label}</option>
              ))}
              <option value="service">全部服务日志</option>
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
          <div className="flex items-center gap-1.5">
            <Input
              aria-label="关键词"
              type="search"
              maxLength={128}
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              placeholder="搜索片名、动作或 status=302"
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
              setFilters({ kind: "", level: "", q: "" });
              setDraft("");
              setGrouped(true);
              setCursors([""]);
            }}
          >
            <RotateCcw size={12} />
            重置
          </Button>
        </form>
        <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-xs text-secondary">
          <label className="inline-flex cursor-pointer items-center gap-2">
            <input type="checkbox" checked={["WARN", "ERROR"].includes(filters.level)}
              onChange={(e) => change("level", e.target.checked ? "WARN" : "")} />
            仅异常
          </label>
          <label className="inline-flex cursor-pointer items-center gap-2">
            <input type="checkbox" checked={grouped} onChange={(e) => {
              setGrouped(e.target.checked);
              setCursors([""]);
            }} />
            合并重复请求
          </label>
        </div>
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
          className="divide-y divide-line text-xs"
        >
          {query.data?.items.map((entry) => (
            <li
              key={entry.node_id + ":" + entry.id}
              className="space-y-1 px-4 py-2.5 transition-colors hover:bg-subtle/45"
            >
              <details className="group wrap-anywhere">
                <summary className="flex cursor-pointer list-none flex-wrap items-center gap-x-2 gap-y-1.5">
                  <time dateTime={entry.at} className="text-[11px] tabular-nums text-muted">
                    {date(entry.at)}
                  </time>
                  <Badge tone={tones[entry.level]} dot>
                    {categories[entry.category ?? (entry.kind === "playback" ? "playback" : "system")]}
                  </Badge>
                  {["WARN", "ERROR"].includes(entry.level) && (
                    <Badge tone={tones[entry.level]}>{entry.level === "ERROR" ? "错误" : "警告"}</Badge>
                  )}
                  <span className="min-w-0 basis-full text-[13px] leading-5 text-secondary sm:flex-1">
                    {(entry.title || entry.kind === "playback") && (
                      <strong className="mr-2 font-medium text-ink">{entry.title || "未知影片"}</strong>
                    )}
                    {entry.summary || entry.message}
                  </span>
                  {(entry.repeats ?? 1) > 1 && <Badge tone="neutral">× {entry.repeats}</Badge>}
                  <span className="ml-auto text-[11px] text-muted group-open:text-ink">日志详情</span>
                </summary>
                <div className="mt-2 rounded-lg bg-subtle/50 px-3 py-2 font-mono text-[11px] leading-relaxed text-muted">
                <p>{entry.level} · {entry.message}</p>
                <p>{entry.node_id} · {entry.target}</p>
                {Object.entries(entry.fields).map(([key, value]) => (
                  <p key={key}>{key}={value}</p>
                ))}
                {entry.omitted_fields > 0 && <p>另有 {entry.omitted_fields} 个字段已省略</p>}
                </div>
              </details>
              {entry.fields.file && (entry.kind === "playback" || entry.category === "library" || entry.category === "prewarm") &&
                <Button variant="ghost" size="sm" onClick={() => openFile({id:entry.fields.file, taskId:entry.fields.task_id})}>
                  查看文件进度
                </Button>}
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
      {file && <FileDrawer target={file} onClose={() => openFile(null)} />}
    </Card>
  );
}
