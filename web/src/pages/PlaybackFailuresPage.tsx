import { useState } from "react";
import type {
  PlaybackFailure,
  PlaybackFailurePage,
  PlaybackFailureStage,
  Server,
  Task,
} from "../api";
import { Button, ButtonLink } from "../components/ui/Button";
import { Badge } from "../components/ui/Badge";
import { Card } from "../components/ui/Card";
import { Drawer } from "../components/ui/Drawer";
import { DataList } from "../components/ui/DataList";
import { EmptyState } from "../components/ui/EmptyState";
import { Field, Select, HelpTip } from "../components/ui/FormControls";
import { PlaybackStats } from "../components/domain/PlaybackStats";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useConsole } from "../lib/console";
import { date } from "../lib/format";
import { href, parseRoute } from "../lib/router";
import { CheckCircle2, ChevronRight, Pause, Play, RefreshCw, RotateCcw } from "lucide-react";

const stages: Record<PlaybackFailureStage, { label: string; advice: string }> = {
  authorization: {
    label: "身份与权限",
    advice:
      "检查客户端登录状态、用户媒体库权限，以及反代是否保留认证头。上游校验异常时也需检查媒体服务器连接。",
  },
  routing: {
    label: "媒体服务器路由",
    advice: "检查请求 Host、监听端口与已启用媒体服务器的路由配置。",
  },
  scope: {
    label: "任务与来源范围",
    advice:
      "核对媒体服务器绑定的任务。内部取链还需检查来源 CIDR、resolver Host 与隔离设置。",
  },
  mapping: {
    label: "文件映射",
    advice:
      "核对托管文件状态、媒体服务器路径映射及媒体库扫描结果；在托管文件中检查或修复该文件。",
  },
  quota: {
    label: "限流与配额",
    advice: "检查账号播放配额与冷却状态，等待恢复后再试，避免连续重复请求。",
  },
  upstream: {
    label: "上游请求",
    advice: "检查媒体服务器连接、115 账号授权和相关服务日志。",
  },
  response: {
    label: "直链响应",
    advice: "检查直链响应及域名改写配置，保留现有 URL 校验与权限保护。",
  },
  unknown: {
    label: "未分类",
    advice: "查看相关日志和部署自检，进一步确认失败阶段。",
  },
};

const reasons: Record<string, string> = {
  missing_token: "播放请求缺少有效用户凭据",
  invalid_token: "播放用户凭据无法验证",
  authorization_lookup: "用户权限校验未通过或无法完成",
  policy_user_lookup: "无法确认分流规则使用的媒体用户",
  unknown_server: "没有匹配到可用媒体服务器",
  resolver_scope: "内部解析来源或范围未通过校验",
  empty_scope: "媒体服务器没有可用任务范围",
  task_scope: "文件不在媒体服务器授权任务范围内",
  invalid_path: "播放路径无效",
  file_not_found: "文件未找到、非活跃或不可见",
  ambiguous_file: "文件映射存在多个候选",
  link_rate_limited: "取链受到限流或冷却限制",
  resolver_upstream: "取链上游请求未完成",
  invalid_redirect: "直链响应未通过验证",
  invalid_rewrite: "直链改写结果未通过验证",
  internal_resolve: "内部取链请求失败",
  unmanaged_source: "非托管媒体回源失败",
  streaming_manifest: "播放清单回源失败",
  progressive_transcode: "转码回源失败",
  head_passthrough: "HEAD 回源失败",
  playback_policy: "播放策略回源失败",
};

const kinds: Record<string, string> = {
  stream: "流媒体",
  download: "下载",
  manifest: "播放清单",
  resolve: "取链",
};

function initialFilters() {
  const q = parseRoute().query;
  return {
    minutes: ["15", "60", "1440"].includes(q.get("minutes") || "")
      ? q.get("minutes")!
      : "60",
    node_id: q.get("node_id") || "",
    server_id: q.get("server_id") || "",
    task_id: q.get("task_id") || "",
    stage: Object.hasOwn(stages, q.get("stage") || "") ? q.get("stage")! : "",
    listener: ["client", "internal"].includes(q.get("listener") || "")
      ? q.get("listener")!
      : "",
    status: /^[45]\d{2}$/.test(q.get("status") || "") ? q.get("status")! : "",
  };
}

export function PlaybackFailuresPage() {
  const { call, seconds } = useConsole();
  const [filters, setFilters] = useState(initialFilters);
  const [paused, setPaused] = useState(false);
  const [cursors, setCursors] = useState<string[]>([""]);
  const [selected, setSelected] = useState<PlaybackFailure | null>(null);

  const before = cursors.at(-1) || "";
  const params = new URLSearchParams(
    Object.entries({ ...filters, before, limit: "50" }).filter(([, value]) => value),
  );
  const query = usePollingQuery<PlaybackFailurePage>(
    call,
    "/api/v1/playback-failures?" + params,
    paused || before ? 0 : seconds,
  );
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const servers = usePollingQuery<Server[]>(call, "/api/v1/media-servers");

  const change = (key: keyof typeof filters, value: string) => {
    setFilters((old) => ({ ...old, [key]: value }));
    setCursors([""]);
  };

  const data = query.data;
  const sources = data?.sources ?? [];
  const stale = sources.filter(
    (s) => s.stale && (!filters.node_id || s.node_id === filters.node_id),
  );

  const selectedServer = selected && !servers.error
    ? servers.data?.find((s) => s.id === selected.server_id)
    : undefined;
  const selectedTask = selected && !tasks.error
    ? tasks.data?.find((t) => t.id === selected.task_id)
    : undefined;

  return (
    <div className="space-y-5">
      <PlaybackStats
        call={call}
        seconds={seconds}
        tasks={tasks.data}
        servers={servers.data}
      />

      <Card
        flush
        title={
          <span className="inline-flex items-center gap-1.5">
            近期播放失败诊断
            <HelpTip text="仅统计内存缓存内的 HTTP 4xx/5xx 请求（本机 2000 条、每代理 200 条）。302 跳转后的 CDN 拒绝或解码失败需客户端日志确认。" />
          </span>
        }
        description={
          data
            ? `窗口内失败 ${data.summary.failures} 次 · 涉及 ${data.summary.affected_servers} 台媒体服务器 / ${data.summary.affected_tasks} 个任务`
            : "按节点、媒体服务器、任务和阶段快速定位失败原因"
        }
        actions={
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              variant="secondary"
              size="sm"
              loading={query.loading}
              onClick={() => {
                if (before) setCursors([""]);
                else void query.reload();
              }}
            >
              <RefreshCw size={12} />
              刷新
            </Button>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => setPaused((v) => !v)}
            >
              {paused ? <Play size={12} /> : <Pause size={12} />}
              {paused ? "恢复轮询" : "暂停"}
            </Button>
            <ButtonLink
              variant="ghost"
              size="sm"
              href={href("activity/logs", {
                kind: "playback",
                node_id: filters.node_id,
              })}
            >
              播放日志
            </ButtonLink>
          </div>
        }
      >
        <div className="space-y-3 border-b border-line px-4 py-3.5">
          <div className="grid grid-cols-2 gap-2.5 md:grid-cols-4 lg:grid-cols-7">
            <Field>
              <Select
                aria-label="诊断时间窗口"
                value={filters.minutes}
                onChange={(e) => change("minutes", e.target.value)}
              >
                <option value="15">最近 15 分钟</option>
                <option value="60">最近 1 小时</option>
                <option value="1440">最近 24 小时</option>
              </Select>
            </Field>
            <Field>
              <Select
                aria-label="诊断请求入口"
                value={filters.listener}
                onChange={(e) => change("listener", e.target.value)}
              >
                <option value="">全部入口</option>
                <option value="client">客户端入口</option>
                <option value="internal">内部取链</option>
              </Select>
            </Field>
            <Field>
              <Select
                aria-label="诊断代理节点"
                value={filters.node_id}
                onChange={(e) => change("node_id", e.target.value)}
              >
                <option value="">全部节点</option>
                {sources.map((s) => (
                  <option key={s.node_id} value={s.node_id}>
                    {s.node_id}
                    {s.local ? "（本机）" : s.stale ? "（超时）" : ""}
                  </option>
                ))}
              </Select>
            </Field>
            <Field>
              <Select
                aria-label="诊断媒体服务器"
                value={filters.server_id}
                onChange={(e) => change("server_id", e.target.value)}
              >
                <option value="">全部服务器</option>
                {servers.data?.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                  </option>
                ))}
              </Select>
            </Field>
            <Field>
              <Select
                aria-label="诊断同步任务"
                value={filters.task_id}
                onChange={(e) => change("task_id", e.target.value)}
              >
                <option value="">全部任务</option>
                {tasks.data?.map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name}
                  </option>
                ))}
              </Select>
            </Field>
            <Field>
              <Select
                aria-label="诊断失败阶段"
                value={filters.stage}
                onChange={(e) => change("stage", e.target.value)}
              >
                <option value="">全部阶段</option>
                {Object.entries(stages).map(([value, info]) => (
                  <option key={value} value={value}>
                    {info.label}
                  </option>
                ))}
              </Select>
            </Field>
            <Field>
              <Select
                aria-label="诊断 HTTP 状态"
                value={filters.status}
                onChange={(e) => change("status", e.target.value)}
              >
                <option value="">全部状态码</option>
                {Array.from(
                  new Set(
                    [
                      "400",
                      "401",
                      "403",
                      "404",
                      "405",
                      "429",
                      "500",
                      "502",
                      "503",
                      "504",
                      filters.status,
                      ...Object.keys(data?.summary.by_status ?? {}),
                    ].filter(Boolean),
                  ),
                )
                  .sort()
                  .map((s) => (
                    <option key={s} value={s}>
                      HTTP {s}
                    </option>
                  ))}
              </Select>
            </Field>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap gap-1.5" aria-label="失败阶段汇总">
              {data &&
                (
                  Object.entries(data.summary.by_stage) as [
                    PlaybackFailureStage,
                    number,
                  ][]
                ).map(([stage, count]) => (
                  <Button
                    key={stage}
                    size="sm"
                    variant={filters.stage === stage ? "primary" : "secondary"}
                    aria-pressed={filters.stage === stage}
                    onClick={() =>
                      change("stage", filters.stage === stage ? "" : stage)
                    }
                  >
                    {(stages[stage] ?? stages.unknown).label} ({count})
                  </Button>
                ))}
            </div>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                setFilters({
                  minutes: "60",
                  node_id: "",
                  server_id: "",
                  task_id: "",
                  stage: "",
                  listener: "",
                  status: "",
                });
                setCursors([""]);
              }}
            >
              <RotateCcw size={12} />
              重置筛选
            </Button>
          </div>
        </div>

        {query.error && (
          <p role="alert" className="mx-4 mt-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
            诊断读取失败，已有结果可能过期：{query.error}
          </p>
        )}
        {stale.map((s) => (
          <p role="status" key={s.node_id} className="mx-4 mt-3 text-xs text-warn">
            节点 {s.node_id} 上报超时（最近上报 {date(s.last_report_at)}），结果可能不完整。
          </p>
        ))}

        {query.loading && !data ? (
          <p role="status" className="px-4 py-8 text-center text-xs text-muted">
            正在读取失败请求…
          </p>
        ) : data?.items.length === 0 ? (
          <EmptyState
            icon={CheckCircle2}
            title="当前时间窗口内无失败请求"
            description="缓存中暂无匹配的 HTTP 4xx/5xx 失败记录；302 后的 CDN 播放状态以实际客户端为准。"
          />
        ) : (
          <ol aria-label="近期失败请求" className="divide-y divide-line">
            {data?.items.map((row) => {
              const stage = stages[row.stage] ?? stages.unknown;
              const sName = servers.data?.find((s) => s.id === row.server_id)?.name;
              const tName = tasks.data?.find((t) => t.id === row.task_id)?.name;
              return (
                <li
                  key={row.node_id + ":" + row.id}
                  onClick={() => setSelected(row)}
                  className="group flex cursor-pointer flex-wrap items-center justify-between gap-3 px-4 py-3 transition-colors hover:bg-subtle/55 md:flex-nowrap"
                >
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <Badge tone="danger">HTTP {row.status}</Badge>
                      <Badge tone="neutral">{stage.label}</Badge>
                      <span className="text-[13px] font-medium text-ink group-hover:text-accent">
                        {row.reason
                          ? (reasons[row.reason] ?? row.reason)
                          : "失败原因未记录"}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-muted">
                      <span>{row.listener === "internal" ? "内部取链" : "客户端入口"}</span>
                      {sName && <span>· {sName}</span>}
                      {tName && <span>· {tName}</span>}
                      <span>· {row.node_id}</span>
                      {row.elapsed_ms !== null && (
                        <span>· {row.elapsed_ms.toFixed(1)}ms</span>
                      )}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-2 font-mono text-[11px] text-muted">
                    <time dateTime={row.at}>{date(row.at)}</time>
                    <ChevronRight size={14} className="opacity-40 group-hover:opacity-100" />
                  </div>
                </li>
              );
            })}
          </ol>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line px-4 py-3 text-xs text-muted">
          <span>
            {before
              ? "查看历史分页中（自动刷新暂停）"
              : paused || !seconds
                ? "自动刷新已暂停"
                : `每 ${seconds}s 刷新缓存`}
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
              disabled={!data?.next_before || query.loading}
              onClick={() => {
                if (data?.next_before)
                  setCursors((v) => [...v, data.next_before!]);
              }}
            >
              更早失败
            </Button>
            {cursors.length > 1 && (
              <Button variant="ghost" size="sm" onClick={() => setCursors([""])}>
                回到最新
              </Button>
            )}
          </div>
        </div>
      </Card>

      {selected && (
        <Drawer
          title={`HTTP ${selected.status} · ${(stages[selected.stage] ?? stages.unknown).label}`}
          description={date(selected.at)}
          onClose={() => setSelected(null)}
        >
          <div className="space-y-5">
            <div className="rounded-xl border border-danger-line bg-danger-soft/60 p-4">
              <p className="text-sm font-semibold text-danger">
                {selected.reason
                  ? (reasons[selected.reason] ?? selected.reason)
                  : "失败原因未记录"}
              </p>
              <p className="mt-2 text-xs leading-relaxed text-ink">
                排查建议：{(stages[selected.stage] ?? stages.unknown).advice}
              </p>
            </div>

            <DataList
              items={[
                ["HTTP 状态", `HTTP ${selected.status}`],
                ["失败阶段", (stages[selected.stage] ?? stages.unknown).label],
                [
                  "请求入口",
                  selected.listener === "client"
                    ? "客户端播放入口"
                    : selected.listener === "internal"
                      ? "内部取链入口"
                      : "未记录",
                ],
                [
                  "请求类型",
                  selected.kind
                    ? (kinds[selected.kind] ?? selected.kind)
                    : "未记录",
                ],
                ["HTTP 方法", selected.method ?? "—"],
                [
                  "响应头耗时",
                  selected.elapsed_ms === null
                    ? "—"
                    : `${selected.elapsed_ms.toFixed(1)} ms`,
                ],
                ["节点", selected.node_id],
                [
                  "媒体服务器",
                  selectedServer?.name || selected.server_id || "未关联",
                ],
                ["同步任务", selectedTask?.name || selected.task_id || "未关联"],
              ]}
            />

            <div className="flex flex-wrap gap-2 border-t border-line pt-4">
              <ButtonLink
                size="sm"
                href={href("activity/logs", {
                  kind: "playback",
                  node_id: selected.node_id,
                  q: selected.task_id
                    ? `task_id=${selected.task_id}`
                    : selected.server_id
                      ? `server_id=${selected.server_id}`
                      : selected.reason
                        ? `reason=${selected.reason}`
                        : `status=${selected.status}`,
                })}
              >
                查看相关日志
              </ButtonLink>
              {selectedTask && selectedServer && (
                <ButtonLink
                  size="sm"
                  href={href("settings/diagnostics", {
                    task_id: selectedTask.id,
                    media_server_id: selectedServer.id,
                  })}
                >
                  进入部署自检
                </ButtonLink>
              )}
              {selectedTask && (
                <ButtonLink
                  size="sm"
                  href={href("activity/files", { task_id: selectedTask.id })}
                >
                  文件检查与修复
                </ButtonLink>
              )}
              {selectedServer && (
                <ButtonLink
                  size="sm"
                  href={href(`media/servers/${selectedServer.id}`)}
                >
                  媒体服务器设置
                </ButtonLink>
              )}
            </div>
          </div>
        </Drawer>
      )}
    </div>
  );
}
