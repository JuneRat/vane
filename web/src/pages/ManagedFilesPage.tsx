import { Button } from "../components/ui/Button";
import { Select, Input, FieldGrid, Field } from "../components/ui/FormControls";
import { Badge } from "../components/ui/Badge";
import { DataList } from "../components/ui/DataList";
import type { ManagedFile, ManagedFilePage, ManagedFileDetail } from "../api";
import { parseRoute, navigate } from "../lib/router";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useEffect, useState } from "react";
import { base, date, type Action, type Call, type Task } from "../api/index";

const statuses: Record<string, string> = {
  ACTIVE: "已登记",
  WRITING: "待完成写入",
  MOVING: "待完成移动",
  CONFLICT_CREATE: "创建冲突",
  CONFLICT_MOVE: "移动冲突",
  DELETE_FROZEN: "删除待审批",
  DELETED: "已删除（历史）",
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
    "可能已被外部程序修改。请核对并自行移开占位文件，再重试；修复会保留这些内容。",
  ],
  NOT_REGULAR: [
    "路径被占用",
    "该路径是目录、符号链接或其他特殊文件，请先处理占位。",
  ],
  PRESENT_UNVERIFIED: [
    "存在，无法核验内容",
    "远端未提供内容指纹。不会覆盖无法确认归属的现有内容。",
  ],
  UNTRACKED: [
    "未持有本地路径",
    "创建冲突可在占位解除后重试；已删除记录仅供查询。",
  ],
  UNAVAILABLE: ["无法检查", "检查本地根目录挂载、访问权限和路径中的符号链接。"],
  BUSY: ["暂未检查", "同步或运维操作正在占用任务，请稍后刷新详情。"],
};
const join = (root: string, rel: string) => root.replace(/\/$/, "") + "/" + rel;
function bytes(raw: string) {
  const n = Number(raw);
  if (!Number.isFinite(n)) return raw + " B";
  const unit =
    n >= 1024 ** 3
      ? ([1024 ** 3, "GiB"] as const)
      : n >= 1024 ** 2
        ? ([1024 ** 2, "MiB"] as const)
        : ([1024, "KiB"] as const);
  return n < 1024 ? `${raw} B` : `${(n / unit[0]).toFixed(1)} ${unit[1]}`;
}

export function ManagedFiles({
  call,
  act,
  tasks,
  revision,
  onRuns,
  pollSeconds = 0,
}: {
  call: Call;
  act: Action;
  tasks: Task[];
  revision: number;
  pollSeconds?: number;
  onRuns: () => void;
}) {
  const [filters, setFilters] = useState({
    task_id: parseRoute().query.get("task_id") || "",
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
  const [open, setOpen] = useState("");
  const [refresh, setRefresh] = useState(0);
  const params = new URLSearchParams({ limit: "20" });
  for (const [key, value] of Object.entries(filters))
    if (value) params.set(key, value);
  const cursor = cursors[cursors.length - 1];
  if (cursor) params.set("after", cursor);
  const path = base + "/media-files?" + params;
  const query = usePollingQuery<ManagedFilePage>(call, path, pollSeconds);
  const { loading, error, reload } = query;
  useEffect(() => {
    if (revision || refresh) void reload();
  }, [revision, refresh, reload]);
  const page = query.data;
  const task = tasks.find((t) => t.id === filters.task_id);
  const selection = Object.values(selected);
  const editable = !!task?.enabled;
  function filter(key: keyof typeof filters, value: string) {
    setFilters((old) => ({ ...old, [key]: value }));
    setCursors([null]);
    setSelected({});
    setOpen("");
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
        setRefresh((n) => n + 1);
        navigate("runs", { task_id: files[0].task_id, run_id: result.run_id });
      },
      `已提交 ${files.length} 个文件${action === "RETRY" ? "重试" : "补建"}，请在运行记录查看 FILE_REPAIR 结果`,
    );
  }
  return (
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-label="托管文件管理"
    >
      <p className="my-2.5 wrap-anywhere text-muted">
        查询网盘与本地文件的对应关系。数据库状态不代表文件当前仍在磁盘上，展开详情可检查本地状态。
      </p>
      <FieldGrid>
        <Field>
          文件所属任务
          <Select
            value={filters.task_id}
            onChange={(e) => filter("task_id", e.target.value)}
          >
            <option value="">全部任务（只读）</option>
            {tasks.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}
                {t.enabled ? "" : "（已停用）"}
              </option>
            ))}
          </Select>
        </Field>
        <Field>
          文件状态
          <Select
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
          文件类型
          <Select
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
      </FieldGrid>
      <form
        className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px] md:flex md:items-end md:gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          filter("q", search.trim());
        }}
      >
        <Field className="flex-1">
          搜索路径或网盘文件 ID
          <Input
            maxLength={256}
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="电影名、本地路径或文件 ID"
          />
        </Field>
        <Button variant="secondary" type="submit" className="mb-3 md:mb-4">
          搜索文件
        </Button>
      </form>
      {!editable && (
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          {task
            ? "启用任务后可提交修复。"
            : "选择一个任务后可勾选文件进行修复。"}
        </small>
      )}
      {error && (
        <p
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
          role="alert"
        >
          文件列表读取失败{page ? "，显示上次数据" : ""}：{error}
        </p>
      )}
      {loading && (
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          正在更新文件列表…
        </small>
      )}
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        <span className="text-xs">已选 {selection.length} / 100</span>
        <Button
          variant="secondary"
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
          选择本页可修复项
        </Button>
        <Button
          variant="secondary"
          disabled={!selection.length}
          onClick={() => setSelected({})}
        >
          清空选择
        </Button>
        <Button
          disabled={
            !editable ||
            loading ||
            !!error ||
            !selection.length ||
            !selection.every((f) => f.can_retry)
          }
          onClick={() => repair(selection, "RETRY")}
        >
          重试选中
        </Button>
        <Button
          disabled={
            !editable ||
            loading ||
            !!error ||
            !selection.length ||
            !selection.every((f) => f.can_rebuild_strm)
          }
          onClick={() => repair(selection, "REBUILD_STRM")}
        >
          补建选中 STRM
        </Button>
      </div>
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        重试会重新核对远端并处理所选文件；补建仅处理缺失的视频
        STRM。冻结待审与已删除记录不可修复。筛选变化会清空选择，翻页保留选择。
      </small>
      <div>
        {page?.items.map((file) => (
          <article className="border-t border-line" key={file.id}>
            <div className="flex flex-wrap items-center gap-3 py-3.5 md:flex-nowrap">
              <Input
                type="checkbox"
                aria-label={"选择 " + file.remote_rel_path}
                checked={!!selected[file.id]}
                disabled={
                  !editable ||
                  loading ||
                  !!error ||
                  !file.can_retry ||
                  (!selected[file.id] && selection.length >= 100)
                }
                onChange={(e) => select(file, e.target.checked)}
              />
              <button
                className="block min-w-0 flex-1 cursor-pointer bg-transparent p-0 text-left whitespace-normal text-ink wrap-anywhere focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent"
                aria-expanded={open === file.id}
                onClick={() => setOpen(open === file.id ? "" : file.id)}
              >
                <strong>{file.remote_rel_path}</strong>
                <span className="block text-xs font-normal text-muted">
                  本地：{file.local_rel_path ?? "尚未持有本地文件"}
                </span>
              </button>
              <div className="basis-full pl-7 md:basis-auto md:pl-0">
                <Badge tone={file.status === "ACTIVE" ? "good" : "neutral"}>
                  {statuses[file.status] ?? file.status}
                </Badge>
                <small className="block font-normal wrap-anywhere text-xs text-muted">
                  {categories[file.category] ?? file.category} ·{" "}
                  {bytes(file.size_bytes)}
                </small>
                {!filters.task_id && (
                  <small className="block font-normal wrap-anywhere text-xs text-muted">
                    {tasks.find((t) => t.id === file.task_id)?.name ??
                      file.task_id}
                  </small>
                )}
              </div>
            </div>
            {open === file.id && (
              <FileDetail
                key={file.id}
                id={file.id}
                call={call}
                revision={revision + refresh}
                editable={editable}
                repair={repair}
              />
            )}
          </article>
        ))}
        {page && !page.items.length && (
          <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
            没有匹配的托管文件。首次同步完成后会在这里显示。
          </p>
        )}
      </div>
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        <Button
          variant="secondary"
          disabled={loading || cursors.length === 1}
          onClick={() => {
            setOpen("");
            setCursors((v) => v.slice(0, -1));
          }}
        >
          上一页
        </Button>
        <span className="text-xs">第 {cursors.length} 页 · 每页 20 条</span>
        <Button
          variant="secondary"
          disabled={loading || !!error || !page?.next}
          onClick={() => {
            setOpen("");
            setCursors((v) => [...v, page?.next ?? null]);
          }}
        >
          下一页
        </Button>
        <Button
          variant="secondary"
          disabled={loading}
          onClick={() => setRefresh((n) => n + 1)}
        >
          刷新文件列表
        </Button>
        <Button variant="secondary" onClick={onRuns}>
          查看运行记录
        </Button>
      </div>
    </section>
  );
}

function FileDetail({
  id,
  call,
  revision,
  editable,
  repair,
}: {
  id: string;
  call: Call;
  revision: number;
  editable: boolean;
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
        if (active) setError(String(e));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [id, call, revision, refresh]);
  const file = detail?.file;
  const local = detail && localStates[detail.local.state];
  return (
    <div className="bg-canvas p-[18px]" role="region" aria-label="文件详情">
      {error && (
        <p
          role="alert"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          详情读取失败：{error}
        </p>
      )}
      {loading && (
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          正在检查本地状态…
        </small>
      )}
      {detail && file && (
        <>
          <h3 className="my-3 text-[15px] font-semibold">
            {local?.[0] ?? detail.local.state}
          </h3>
          <p className="my-2.5 wrap-anywhere text-muted">{local?.[1]}</p>
          <small className="block font-normal wrap-anywhere text-xs text-muted">
            检查时间：{date(detail.local.checked_at)} ·
            这是检查时的快照，修复执行前仍会重新核验。
          </small>
          <DataList
            layout="wide"
            items={[
              [
                "网盘路径",
                join(detail.task.remote_root_path, file.remote_rel_path),
              ],
              [
                "本地路径",
                file.local_rel_path
                  ? join(detail.task.local_root, file.local_rel_path)
                  : "未持有",
              ],
              ...(file.pending_target_path
                ? [
                    [
                      "待移动目标",
                      join(detail.task.local_root, file.pending_target_path),
                    ] as [string, string],
                  ]
                : []),
              [
                "网盘文件 ID",
                <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                  {file.file_id}
                </code>,
              ],
              ["记录状态", statuses[file.status]],
              ["远端大小", file.size_bytes + " 字节"],
              ["SHA1", file.sha1 ?? "远端未提供"],
              ["远端修改时间", date(file.remote_mtime)],
              ["最近远端确认", date(file.last_seen_at)],
              ["连续缺失扫描", file.missing_scans],
              [
                "删除保护",
                file.delete_protected ? "已保护（删除申请曾被驳回）" : "未设置",
              ],
            ]}
          />
        </>
      )}
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        <Button
          variant="secondary"
          disabled={loading}
          onClick={() => setRefresh((n) => n + 1)}
        >
          刷新文件详情
        </Button>
        {file && (
          <>
            <Button
              disabled={!editable || loading || !!error || !file.can_retry}
              onClick={() => repair([file], "RETRY")}
            >
              重试此文件
            </Button>
            <Button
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
          </>
        )}
      </div>
    </div>
  );
}
