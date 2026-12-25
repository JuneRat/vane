import { FileDrawer, useFileRepair } from "../components/domain/FileDrawer";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useConsole } from "../lib/console";
import { fileStatuses as statuses } from "../lib/labels";
import { parseRoute } from "../lib/router";
import { useState } from "react";
import { base, type Call, type Task, type ManagedFile, type ManagedFilePage } from "../api";
import { Button } from "../components/ui/Button";
import { Select, Input, Field } from "../components/ui/FormControls";
import { Badge } from "../components/ui/Badge";
import { Card } from "../components/ui/Card";
import { EmptyState } from "../components/ui/EmptyState";
import { bytes } from "../lib/format";
import { fileTones } from "../lib/labels";
import {
  ChevronRight,
  Files,
  RefreshCw,
  Search,
  Wrench,
} from "lucide-react";

const categories: Record<string, string> = {
  VIDEO: "视频 / STRM",
  SUBTITLE: "字幕",
  NFO: "NFO",
  IMAGE: "图片",
};
export function ManagedFiles({
  call,
  tasks,
  revision,
  onRuns,
  pollSeconds = 0,
  fixedTaskId,
}: {
  call: Call;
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
  const [openFile, setOpenFile] = useState<{id:string; task_id?:string} | null>(() => {
    const id = parseRoute().query.get("file");
    return !fixedTaskId && id && /^[a-zA-Z0-9-]{1,64}$/.test(id) ? {id} : null;
  });
  const {repair, blocked, uncertain} = useFileRepair();
  const {overview} = useConsole();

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
    cursors.length === 1 ? pollSeconds : 0, revision,
  );
  const { loading, error, reload } = query;
  const page = query.data;
  const task = tasks.find((t) => t.id === effectiveTaskId);
  const selection = page?.items.filter(file => selected[file.id]?.row_version === file.row_version && file.can_retry) ?? [];
  const editable = !!task?.enabled && !task.summary?.active_run && !blocked;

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
            onClick={() => void reload()}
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
                · {!task ? "按单个任务筛选后可批量勾选修复" : !task.enabled ? "启用任务后可批量修复" : "暂不可批量修复"}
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
          <table className="managed-files w-full border-collapse text-left text-xs">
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
                    <label className="flex size-11 items-center justify-center md:size-auto">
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
                    </label>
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

      {overview?.recovery?.held && <p className="p-3 text-sm text-warn">维护或恢复保护中，暂不可修复。</p>}
      {uncertain && <p role="alert" className="p-3 text-sm text-warn">未确认修复结果，请先查看运行记录，再重新进入页面。</p>}
      {openFile && <FileDrawer target={{id:openFile.id,taskId:openFile.task_id || effectiveTaskId}}
        tasks={fixedTaskId ? undefined : tasks} onClose={() => setOpenFile(null)} />}
    </Card>
  );
}
