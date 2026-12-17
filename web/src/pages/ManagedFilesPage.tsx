import { formatError } from "../lib/format";
import { Button } from "../components/ui/Button";
import { Select, Input, Field } from "../components/ui/FormControls";
import { Badge } from "../components/ui/Badge";
import { Card } from "../components/ui/Card";
import { Drawer } from "../components/ui/Drawer";
import { DataList } from "../components/ui/DataList";
import { EmptyState } from "../components/ui/EmptyState";
import { runStatuses } from "../components/domain/RunDetailPanel";
import { refreshStates } from "../lib/mediaRefresh";
import type { MediaRefreshPage, ManagedFile, ManagedFilePage, ManagedFileDetail } from "../api";
import { href, parseRoute, navigate } from "../lib/router";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useEffect, useState } from "react";
import { base, date, type Action, type Call, type Task } from "../api/index";
import { bytes } from "../lib/format";
import { fileTones } from "../lib/labels";
import {
  ChevronRight,
  Files,
  RefreshCw,
  Search,
  Wrench,
} from "lucide-react";

const statuses: Record<string, string> = {
  ACTIVE: "已登记",
  WRITING: "待完成写入",
  MOVING: "待完成移动",
  CONFLICT_CREATE: "创建冲突",
  CONFLICT_MOVE: "移动冲突",
  DELETE_FROZEN: "删除待审批",
  DELETED: "已删除",
};
const categories: Record<string, string> = {
  VIDEO: "视频 / STRM",
  SUBTITLE: "字幕",
  NFO: "NFO",
  IMAGE: "图片",
};
const localStates: Record<string, [string, string]> = {
  MATCHES: ["内容匹配", "本地文件与登记指纹一致。"],
  MISSING: ["本地缺失", "视频可补建 STRM；字幕、NFO、图片可选中重试下载。"],
  DIFFERENT: [
    "内容不一致",
    "可能已被外部程序修改。请核对并自行移开占位文件后重试，修复会保留非托管内容。",
  ],
  NOT_REGULAR: ["路径被占用", "该路径是目录、符号链接或其他特殊文件，请先处理占位。"],
  PRESENT_UNVERIFIED: [
    "存在（无法核验指纹）",
    "远端未提供内容指纹，不会覆盖无法确认归属的现有文件。",
  ],
  UNTRACKED: ["未持有本地路径", "创建冲突可在解除占位后重试；已删除记录仅供查询。"],
  UNAVAILABLE: ["无法检查", "检查本地根目录挂载、权限和路径中的符号链接。"],
  BUSY: ["暂未检查", "同步或运维操作正在占用任务，请稍后刷新详情。"],
};
const join = (root: string, rel: string) =>
  root.replace(/\/$/, "") + "/" + rel;

export function ManagedFiles({
  call,
  act,
  tasks,
  revision,
  onRuns,
  pollSeconds = 0,
  fixedTaskId,
}: {
  call: Call;
  act: Action;
  tasks: Task[];
  revision: number;
  pollSeconds?: number;
  onRuns: () => void;
  fixedTaskId?: string;
}) {
  const [filters, setFilters] = useState({
    task_id: fixedTaskId || parseRoute().query.get("task_id") || "",
    status:
      parseRoute().query.get("status") ||
      (parseRoute().query.get("attention") === "true"
        ? "WRITING,MOVING,CONFLICT_CREATE,CONFLICT_MOVE,DELETE_FROZEN"
        : ""),
    category: "",
    q: "",
  });
  const [search, setSearch] = useState("");
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const [selected, setSelected] = useState<Record<string, ManagedFile>>({});
  const [openFile, setOpenFile] = useState<Pick<ManagedFile, "id" | "remote_rel_path"> | null>(() => {
    const id = parseRoute().query.get("file");
    return !fixedTaskId && id && /^[a-zA-Z0-9-]{1,64}$/.test(id) ? {id, remote_rel_path: ""} : null;
  });
  const [refresh, setRefresh] = useState(0);

  const effectiveTaskId = fixedTaskId || filters.task_id;
  const params = new URLSearchParams({ limit: "20" });
  if (effectiveTaskId) params.set("task_id", effectiveTaskId);
  if (filters.status) params.set("status", filters.status);
  if (filters.category) params.set("category", filters.category);
  if (filters.q) params.set("q", filters.q);
  const cursor = cursors[cursors.length - 1];
  if (cursor) params.set("after", cursor);

  const path = base + "/media-files?" + params;
  const query = usePollingQuery<ManagedFilePage>(
    call,
    path,
    cursors.length === 1 ? pollSeconds : 0,
  );
  const { loading, error, reload } = query;
  useEffect(() => {
    if (revision || refresh) void reload();
  }, [revision, refresh, reload]);

  const page = query.data;
  const task = tasks.find((t) => t.id === effectiveTaskId);
  const selection = page?.items.filter(file => selected[file.id]?.row_version === file.row_version && file.can_retry) ?? [];
  const editable = !!task?.enabled;

  function filter(key: keyof typeof filters, value: string) {
    setFilters((old) => ({ ...old, [key]: value }));
    setCursors([null]);
    setSelected({});
    setOpenFile(null);
  }

  function select(file: ManagedFile, checked: boolean) {
    setSelected((old) => {
      const next = { ...old };
      if (checked && Object.keys(next).length < 100) next[file.id] = file;
      else if (!checked) delete next[file.id];
      return next;
    });
  }

  function repair(files: ManagedFile[], action: "RETRY" | "REBUILD_STRM") {
    if (!files.length) return;
    void act(
      async () => {
        const result = await call<{ run_id: string }>(
          base + "/sync-tasks/" + files[0].task_id + "/repair",
          "POST",
          {
            action,
            files: files.map(({ id, row_version }) => ({ id, row_version })),
          },
        );
        setSelected({});
        setOpenFile(null);
        setRefresh((n) => n + 1);
        navigate("activity/runs", {
          task_id: files[0].task_id,
          run_id: result.run_id,
        });
      },
      `已提交 ${files.length} 个文件${action === "RETRY" ? "重试" : "补建"}，请查看 FILE_REPAIR 运行结果`,
    );
  }

  return (
    <Card
      flush
      title="托管文件管理"
      description="点击任意文件在右侧检查本地磁盘指纹状态并执行定点修复"
      actions={
        <div className="flex flex-wrap items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            disabled={loading}
            onClick={() => setRefresh((n) => n + 1)}
          >
            <RefreshCw size={12} className={loading ? "animate-spin" : ""} />
            刷新
          </Button>
          <Button variant="ghost" size="sm" onClick={onRuns}>
            查看运行记录
          </Button>
        </div>
      }
    >
      <div className="space-y-3 border-b border-line px-4 py-3.5">
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
          {!fixedTaskId && (
            <Field>
              <Select
                aria-label="文件所属任务"
                value={filters.task_id}
                onChange={(e) => filter("task_id", e.target.value)}
              >
                <option value="">全部任务</option>
                {tasks.map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name}
                    {t.enabled ? "" : "（已停用）"}
                  </option>
                ))}
              </Select>
            </Field>
          )}
          <Field>
            <Select
              aria-label="文件状态"
              value={filters.status}
              onChange={(e) => filter("status", e.target.value)}
            >
              <option value="">全部状态</option>
              <option value="WRITING,MOVING,CONFLICT_CREATE,CONFLICT_MOVE,DELETE_FROZEN">
                异常与冲突
              </option>
              <option value="CONFLICT_CREATE,CONFLICT_MOVE">所有冲突</option>
              {Object.entries(statuses).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </Select>
          </Field>
          <Field>
            <Select
              aria-label="文件类型"
              value={filters.category}
              onChange={(e) => filter("category", e.target.value)}
            >
              <option value="">全部类型</option>
              {Object.entries(categories).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </Select>
          </Field>
          <form
            className="flex items-center gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              filter("q", search.trim());
            }}
          >
            <Input
              aria-label="搜索路径或网盘文件 ID"
              maxLength={256}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="搜索文件名、路径或文件 ID…"
            />
            <Button variant="secondary" size="icon" type="submit" aria-label="搜索文件">
              <Search size={14} />
            </Button>
          </form>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-mono text-muted tabular-nums">
              已选 {selection.length} · 翻页清空选择
            </span>
            {!editable && (
              <span className="text-muted">
                · {task ? "启用任务后可批量修复" : "按单个任务筛选后可批量勾选修复"}
              </span>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              variant="secondary"
              size="sm"
              disabled={
                !editable ||
                loading ||
                !!error ||
                !page?.items.some((f) => f.can_retry)
              }
              onClick={() => {
                setSelected((old) => {
                  const next = { ...old };
                  for (const file of page?.items ?? [])
                    if (
                      file.can_retry &&
                      Object.keys(next).length < 100 &&
                      !next[file.id]
                    )
                      next[file.id] = file;
                  return next;
                });
              }}
            >
              选本页可修复项
            </Button>
            {selection.length > 0 && (
              <>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setSelected({})}
                >
                  清空
                </Button>
                <Button
                  size="sm"
                  disabled={
                    !editable ||
                    loading ||
                    !!error ||
                    !selection.every((f) => f.can_retry)
                  }
                  onClick={() => repair(selection, "RETRY")}
                >
                  <Wrench size={12} />
                  重试选中 ({selection.length})
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={
                    !editable ||
                    loading ||
                    !!error ||
                    !selection.every((f) => f.can_rebuild_strm)
                  }
                  onClick={() => repair(selection, "REBUILD_STRM")}
                >
                  补建选中 STRM
                </Button>
              </>
            )}
          </div>
        </div>
      </div>

      {error && (
        <p role="alert" className="mx-4 mt-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          文件列表读取失败{page ? "，显示上次数据" : ""}：{error}
        </p>
      )}

      {page && !page.items.length ? (
        <EmptyState
          icon={Files}
          title="没有匹配的托管文件"
          description="首次扫描入库完成后，受管 .strm 与元数据文件会列在这里。"
        />
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left text-xs">
            <thead>
              <tr className="border-b border-line text-[11px] font-medium text-muted">
                <th className="w-9 px-4 py-2.5">
                  <span className="sr-only">选择</span>
                </th>
                <th className="px-2 py-2.5">远端 / 本地路径</th>
                <th className="px-3 py-2.5 whitespace-nowrap">状态</th>
                <th className="px-3 py-2.5 whitespace-nowrap">类型与大小</th>
                {!effectiveTaskId && <th className="px-3 py-2.5 whitespace-nowrap">任务</th>}
                <th className="w-8 px-3 py-2.5" />
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {page?.items.map((file) => (
                <tr
                  key={file.id}
                  onClick={() => setOpenFile(file)}
                  className="group cursor-pointer transition-colors hover:bg-subtle/60"
                >
                  <td
                    className="px-4 py-3 align-middle"
                    onClick={(e) => e.stopPropagation()}
                  >
                    <Input
                      type="checkbox"
                      aria-label={"选择 " + file.remote_rel_path}
                      checked={selection.includes(file)}
                      disabled={
                        !editable ||
                        loading ||
                        !!error ||
                        !file.can_retry ||
                        (!selected[file.id] && selection.length >= 100)
                      }
                      onChange={(e) => select(file, e.target.checked)}
                    />
                  </td>
                  <td className="max-w-[440px] px-2 py-3 align-middle">
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        setOpenFile(file);
                      }}
                      className="block max-w-full cursor-pointer text-left text-[13px] font-medium text-ink wrap-anywhere group-hover:text-accent focus-visible:outline-2 focus-visible:outline-accent"
                    >
                      {file.remote_rel_path}
                    </button>
                    <div className="mt-0.5 font-mono text-[11px] text-muted wrap-anywhere">
                      {file.local_rel_path ?? "尚未持有本地文件"}
                    </div>
                  </td>
                  <td className="px-3 py-3 align-middle">
                    <Badge
                      tone={fileTones[file.status as keyof typeof fileTones] || "neutral"}
                      dot
                    >
                      {statuses[file.status] ?? file.status}
                    </Badge>
                  </td>
                  <td className="px-3 py-3 align-middle whitespace-nowrap text-secondary">
                    <div>{categories[file.category] ?? file.category}</div>
                    <div className="font-mono text-[11px] text-muted tabular-nums">
                      {bytes(file.size_bytes)}
                    </div>
                  </td>
                  {!effectiveTaskId && (
                    <td className="px-3 py-3 align-middle text-secondary">
                      {tasks.find((t) => t.id === file.task_id)?.name ?? file.task_id}
                    </td>
                  )}
                  <td className="px-3 py-3 text-right align-middle text-muted">
                    <ChevronRight size={14} className="opacity-40 group-hover:opacity-100" />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line px-4 py-3 text-xs text-muted">
        <span className="font-mono tabular-nums">
          第 {cursors.length} 页 · 每页 20 条
          {cursors.length > 1 ? "（翻页期间暂停自动刷新）" : ""}
        </span>
        <div className="flex items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            disabled={loading || cursors.length === 1}
            onClick={() => {
              setOpenFile(null);
              setSelected({});
              setCursors((v) => v.slice(0, -1));
            }}
          >
            上一页
          </Button>
          <Button
            variant="secondary"
            size="sm"
            disabled={loading || !!error || !page?.next}
            onClick={() => {
              setOpenFile(null);
              setSelected({});
              setCursors((v) => [...v, page?.next ?? null]);
            }}
          >
            下一页
          </Button>
        </div>
      </div>

      {openFile && (
        <Drawer
          title="托管文件详情与本地检查"
          description={openFile.remote_rel_path}
          size="lg"
          onClose={() => setOpenFile(null)}
        >
          <FileDetail
            key={openFile.id}
            id={openFile.id}
            call={call}
            revision={revision + refresh}
            tasks={tasks}
            repair={repair}
          />
        </Drawer>
      )}
    </Card>
  );
}

function FileDetail({
  id,
  call,
  revision,
  tasks,
  repair,
}: {
  id: string;
  call: Call;
  revision: number;
  tasks: Task[];
  repair: (files: ManagedFile[], action: "RETRY" | "REBUILD_STRM") => void;
}) {
  const [detail, setDetail] = useState<ManagedFileDetail | null>(null),
    [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0),
    [loading, setLoading] = useState(false);

  useEffect(() => {
    let active = true;
    setLoading(true);
    setError("");
    void call<ManagedFileDetail>(base + "/media-files/" + id)
      .then((d) => {
        if (active) setDetail(d);
      })
      .catch((e) => {
        if (active) setError(formatError(e));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [id, call, revision, refresh]);

  const file = detail?.file;
  const editable = !!tasks.find((t) => t.id === file?.task_id)?.enabled;
  const local = detail && localStates[detail.local.state];

  return (
    <div role="region" aria-label="文件详情" className="space-y-5">
      {error && (
        <p role="alert" className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          详情读取失败：{error}
        </p>
      )}
      {loading && (
        <p className="text-xs text-muted">正在实时检查本地磁盘指纹…</p>
      )}
      {detail && file && (
        <>
          <div className="rounded-xl border border-line bg-subtle/40 p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Badge
                  tone={
                    detail.local.state === "MATCHES"
                      ? "good"
                      : detail.local.state === "MISSING" ||
                          detail.local.state === "DIFFERENT"
                        ? "warn"
                        : "neutral"
                  }
                  dot
                >
                  {local?.[0] ?? detail.local.state}
                </Badge>
                <Badge
                  tone={fileTones[file.status as keyof typeof fileTones] || "neutral"}
                >
                  {statuses[file.status] ?? file.status}
                </Badge>
              </div>
              <span className="font-mono text-[11px] text-muted">
                检查于 {date(detail.local.checked_at)}
              </span>
            </div>
            {local?.[1] && (
              <p className="mt-2 text-xs leading-relaxed text-secondary">
                {local[1]}
              </p>
            )}
          </div>

          {file.category === "VIDEO" && <VideoTrace tasks={tasks} detail={detail} call={call} key={detail.local.checked_at} />}
          <DataList
            layout="wide"
            items={[
              [
                "网盘路径",
                <code key="r" className="font-mono text-xs wrap-anywhere">
                  {join(detail.task.remote_root_path, file.remote_rel_path)}
                </code>,
              ],
              [
                "本地路径",
                <code key="l" className="font-mono text-xs wrap-anywhere">
                  {file.local_rel_path
                    ? join(detail.task.local_root, file.local_rel_path)
                    : "未持有"}
                </code>,
              ],
              ...(file.pending_target_path
                ? [
                    [
                      "待移动目标",
                      <code key="p" className="font-mono text-xs wrap-anywhere">
                        {join(detail.task.local_root, file.pending_target_path)}
                      </code>,
                    ] as [string, React.ReactNode],
                  ]
                : []),
              ["远端大小", bytes(file.size_bytes)],
              ["删除保护", file.delete_protected ? "已开启（曾驳回）" : "未设置"],
            ]}
          />

          <details className="space-y-2 text-xs">
            <summary className="cursor-pointer py-2 font-medium">网盘文件技术详情</summary>
            <DataList layout="wide" items={[
              [
                "网盘文件 ID",
                <code key="id" className="font-mono text-xs wrap-anywhere">
                  {file.file_id}
                </code>,
              ],
              ["精确大小", `${file.size_bytes} B`],
              ["SHA1", <code key="s" className="font-mono text-xs wrap-anywhere">{file.sha1 ?? "未提供"}</code>],
              ["远端修改时间", date(file.remote_mtime)],
              ["最近远端确认", date(file.last_seen_at)],
            ]} />
          </details>

          <div className="flex flex-wrap items-center gap-2 border-t border-line pt-4">
            <Button
              variant="secondary"
              size="sm"
              disabled={loading}
              onClick={() => setRefresh((n) => n + 1)}
            >
              <RefreshCw size={12} />
              重新检查本地
            </Button>
            <Button
              size="sm"
              disabled={!editable || loading || !!error || !file.can_retry}
              onClick={() => repair([file], "RETRY")}
            >
              重试此文件
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={
                !editable ||
                loading ||
                !!error ||
                !file.can_rebuild_strm ||
                detail?.local.state !== "MISSING"
              }
              onClick={() => repair([file], "REBUILD_STRM")}
            >
              补建此 STRM
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

function VideoTrace({ detail, call, tasks }: { tasks: Task[]; detail: ManagedFileDetail; call: Call }) {
  const { observation, file, task } = detail;
  const refresh = usePollingQuery<MediaRefreshPage>(call, base + "/sync-tasks/" + task.id + "/media-refresh");
  const bindings = href("tasks/" + task.id + "/media");
  const current = tasks.find(t => t.id === file.task_id);
  const siblings = current ? tasks.filter(t => t.id !== current.id && !t.retired_at &&
    t.account_id === current.account_id && (t.source_task_id || t.id) === (current.source_task_id || current.id)) : [];
  return <section className="space-y-3 rounded-xl border border-line p-4 text-xs text-secondary" aria-label="影片追踪">
    <h3 className="text-sm font-semibold text-ink">影片追踪</h3>
    <p>收件箱归档 · {observation?.execution_id
      ? <a href={href("storage/organizer", {execution_id: observation.execution_id})}>查看触发本次扫描的归档记录</a>
      : "最近扫描未关联归档记录"}</p>
    <p>最近扫描 · {observation
      ? <a href={href("activity/runs",{run_id:observation.run_id})}>{runStatuses[observation.status] || observation.status} · 查看运行详情</a>
      : <a href={href("tasks/" + task.id + "/sync")}>暂无关联运行，查看同步记录</a>}</p>
    <p>STRM · {detail.local.state === "MATCHES" ? "已验证本地内容" : localStates[detail.local.state]?.[0] || "未验证"}</p>
    <div className="space-y-2">
      <p>媒体库刷新 · <a href={bindings}>检查输出与绑定</a></p>
      {refresh.error ? <p className="text-warn">无法读取刷新记录。</p> : !refresh.data ? <p>正在读取刷新记录…</p>
        : !refresh.data.items.length ? <p className="text-warn">尚未绑定媒体服务器。</p>
        : refresh.data.items.map(item => <div key={item.media_server_id} className="space-y-1 border-l-2 border-line pl-3">
          <div className="flex flex-wrap items-center gap-2">
            <a className="wrap-anywhere" href={href("media/servers/" + item.media_server_id)}>{item.server_name}</a>
            <Badge tone={refreshStates[item.state].tone}>{refreshStates[item.state].label}</Badge>
            {file.status === "ACTIVE" && file.local_rel_path && <a href={href("settings/diagnostics", {
              task_id: task.id, media_server_id:item.media_server_id, sample_id:file.id,
            })}>自检这部影片</a>}
          </div>
          <p>{refreshStates[item.state].help}</p>
          {!!item.blocked_by.length && <a href={bindings}>刷新受阻，查看原因</a>}
        </div>)}
      {refresh.data?.next && <a href={bindings}>查看所有实例</a>}
    </div>
    {!!siblings.length && <section className="space-y-2">
      <h4 className="font-medium text-ink">同一网盘文件的其他输出</h4>
      {siblings.map(output => <RelatedOutput key={output.id + ":" + file.id}
        output={output} fileId={file.file_id} call={call} />)}
    </section>}
    <p>播放 · 未代测。自检可核对媒体条目与 302，实际播放需在客户端确认。</p>
    <a href={href("media/diagnostics", {task_id:task.id})}>查看该同步目录的播放失败记录</a>
  </section>;
}

function RelatedOutput({ output, fileId, call }: { output: Task; fileId: string; call: Call }) {
  const [cursor, setCursor] = useState<string | null>(null);
  const params = new URLSearchParams({task_id:output.id, category:"VIDEO", q:fileId, limit:"50"});
  if (cursor) params.set("after", cursor);
  const query = usePollingQuery<ManagedFilePage>(call, cursor === null ? null : base + "/media-files?" + params);
  // The catalog also matches path fragments. Only an exact remote ID identifies this video.
  const match = query.data?.items.find(f => f.task_id === output.id && f.category === "VIDEO" && f.file_id === fileId);
  const next = query.data?.next;
  return <div className="space-y-1 border-l-2 border-line pl-3 wrap-anywhere">
    <p>{output.name} · <code>{output.local_root}</code></p>
    {cursor === null ? <Button size="sm" variant="secondary" onClick={() => setCursor("")}>核对该输出</Button> :
      query.error ? <Button size="sm" variant="secondary" onClick={() => void query.reload()}>读取失败，重试</Button> :
      !query.data ? <p role="status">正在核对…</p> :
      match ? <a href={href("activity/files", {task_id:output.id, file:match.id})}>
        {statuses[match.status] ?? match.status} · {match.local_rel_path || "暂无本地路径"} · 查看详情与刷新
      </a> : next ? <Button size="sm" variant="secondary" onClick={() => setCursor(next)}>继续核对下一页</Button> :
      <p>未查到该视频的登记记录。</p>}
  </div>;
}
