import { OfflineQuota } from "./OfflineQuota";
import { downloading, useDownloadFeed } from "./useDownloadFeed";
import { toast } from "../../components/ui/Toast";
import { formatError } from "../../lib/format";
import { useEffect, useRef, useState } from "react";
import type {
  Account,
  OfflineTask,
  DirectoryPage,
  Task,
} from "../../api";
import { href } from "../../lib/router";
import { driverOf, supportsOrganizer } from "../../lib/drivers";
import { useConsole } from "../../lib/console";
import { bytes, date } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { downloadStatuses as statuses } from "../../lib/labels";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { EmptyState } from "../../components/ui/EmptyState";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { Input } from "../../components/ui/FormControls";
import { Progress } from "../../components/ui/Progress";
import { DownloadCloud, Plus, RefreshCw, Trash2 } from "lucide-react";

export function OfflineTasks({
  account,
  syncTasks = [],
}: {
  account: Account;
  syncTasks?: Task[];
}) {
  const { call, seconds, idlePaused, overview, openDownload, downloadReceipt } = useConsole();
  const driver = driverOf(account);
  const path = `/api/v1/accounts/${account.id}/offline-tasks`;
  const [auto, setAuto] = useState(true);
  const [filter, setFilter] = useState("全部");
  const [search, setSearch] = useState("");
  const [paths, setPaths] = useState(new Map<string, string>());
  const [submittedPaths, setSubmittedPaths] = useState(new Map<string, string>());
  const [resolving, setResolving] = useState("");
  const [busy, setBusy] = useState(false);
  const [selected, setSelected] = useState<string[]>([]),
    [error, setError] = useState(""),
    [notice, setNotice] = useState("");
  const locked = useRef(false);

  const active = account.status === "ACTIVE";
  const canAdd = active && !overview?.recovery?.held;
  const inboxes = usePollingQuery<import("../storage/organizer").OrganizerRules>(
    call, active ? "/api/v1/organizer/rules" : null, 0, account.id,
  );
  const destinations = inboxes.data?.rules.filter(rule =>
    !rule.manual && rule.account_id === account.id && rule.enabled !== false && !rule.retired_at
  );
  const feed = useDownloadFeed(account, call, active && auto && !busy && (!!seconds || idlePaused), idlePaused);
  const polling = active && auto && (!!seconds || (idlePaused && feed.downloading));
  const query = feed.list;
  const snapshot = query.data;
  const loaded = snapshot?.tasks ?? [];
  const page = snapshot?.page ?? 1;
  const pageCount = Math.max(1, Number(snapshot?.page_count ?? 1));
  const lastPage = Math.min(pageCount, 1_000_000);
  const pagingDisabled = !active || busy || query.loading;
  const toolbar = useRef<HTMLDivElement>(null);
  function goToPage(target: number) {
    if (pagingDisabled || !Number.isInteger(target) || target < 1 || target > lastPage || target === page) return;
    setSelected([]);
    void feed.reload(target);
    toolbar.current?.scrollIntoView({ block: "nearest" });
  }
  const navigation = (
    <div className="flex items-center gap-2">
      <Button type="button" variant="secondary" size="sm" disabled={pagingDisabled || page <= 1}
        onClick={() => goToPage(page - 1)}>上一页</Button>
      <span className="text-xs tabular-nums text-ink" aria-live="polite">第 {page} / {pageCount} 页</span>
      <Button type="button" variant="secondary" size="sm" disabled={pagingDisabled || page >= lastPage}
        onClick={() => goToPage(page + 1)}>下一页</Button>
    </div>
  );
  const known = new Map(paths);
  for (const task of syncTasks) known.set(task.remote_root_id, task.remote_root_path);
  for (const rule of destinations ?? []) known.set(rule.source_dir_id, rule.source_dir_path);
  known.set("0", "/");
  function destination(task: OfflineTask) {
    const id = task.wp_path_id;
    return id ? known.get(id) ?? `目录 ID ${id}` : submittedPaths.get(task.info_hash) ?? "未知目录";
  }
  async function resolvePath(id: string) {
    if (resolving) return;
    setResolving(id);
    try {
      const params = new URLSearchParams({ parent_id: id, offset: "0", limit: "1" });
      const { current } = await call<DirectoryPage>(`/api/v1/accounts/${account.id}/directories?${params}`);
      if (current.id !== id || !current.path) throw new Error("未能确认保存目录");
      setPaths(old => new Map(old).set(id, current.path));
    } catch (e) {
      toast(formatError(e), true);
    } finally {
      setResolving("");
    }
  }
  async function copyPath(path: string) {
    try {
      await navigator.clipboard.writeText(path);
      toast("已复制保存目录");
    } catch {
      toast("请手动选中并复制保存目录", true);
    }
  }
  const term = search.trim().toLowerCase();
  const tasks = loaded.filter(t => {
    const matches = filter === "全部" || (filter === "下载中" ? downloading(t) : statuses[t.status]?.[0] === filter);
    return matches && (!term || [t.name, t.info_hash, t.wp_path_id, destination(t)]
      .some(v => v?.toLowerCase().includes(term)));
  });
  const currentSelection = selected.filter((id) =>
    tasks.some((t) => t.info_hash === id),
  );
  const stale = !!(query.error || snapshot?.error),
    canManage = active && !busy && !query.loading && !stale && !!snapshot?.updated_at;
  function begin() {
    if (locked.current || !active) return false;
    locked.current = true;
    setBusy(true);
    setError("");
    setNotice("");
    return true;
  }
  function finish() {
    locked.current = false;
    setBusy(false);
  }
  useEffect(() => {
    downloadReceipt.current = ({ accountId, directory, results, notice }) => {
      if (accountId !== account.id) return false;
      setNotice(notice);
      setSelected([]);
      feed.submitted(results);
      setPaths(old => new Map(old).set(directory.id, directory.path));
      setSubmittedPaths(old => {
        const next = new Map(old);
        for (const row of results) {
          if (row.success && row.info_hash) next.set(row.info_hash, directory.path);
        }
        return next;
      });
      void feed.reload();
      return true;
    };
    return () => { downloadReceipt.current = null; };
  }, [downloadReceipt, account.id, feed]);

  async function remove(hashes: string[]) {
    if (!canManage || !hashes.length || !begin()) return;
    try {
      if (
        !(await confirmAction(
          `删除账号「${account.name}」的 ${hashes.length} 项云下载任务记录？已下载的网盘文件会保留。`,
        ))
      )
        return;
      const rejected: string[] = [];
      let firstError = "";
      for (const hash of hashes) {
        try {
          await call(`${path}/${encodeURIComponent(hash)}`, "DELETE");
        } catch (e) {
          rejected.push(hash);
          firstError ||= formatError(e);
        }
      }
      setSelected(rejected);
      setNotice(
        `已删除 ${hashes.length - rejected.length} 项任务记录${rejected.length ? `，${rejected.length} 项未确认删除` : ""}；网盘文件已保留`,
      );
      if (firstError) setError(firstError);
      const emptiedLastPage = page === pageCount && page > 1 && hashes.length === loaded.length && !rejected.length;
      await feed.reload(emptiedLastPage ? page - 1 : page);
    } finally {
      finish();
    }
  }
  async function clear(scope: "COMPLETED" | "FAILED") {
    if (!canManage || !begin()) return;
    const label = scope === "COMPLETED" ? "已完成" : "失败";
    try {
      if (
        !(await confirmAction(
          `清理账号「${account.name}」全部${label}的云下载任务记录（包含其他页）？网盘文件会保留。`,
        ))
      )
        return;
      await call(`${path}/clear`, "POST", { scope });
      setSelected([]);
      setNotice(`已清理${label}任务记录；网盘文件已保留`);
      await feed.reload(1);
    } catch (e) {
      setError(formatError(e));
    } finally {
      finish();
    }
  }

  const allSelected =
    tasks.length > 0 && currentSelection.length === tasks.length;

  return (
    <div className="space-y-4">
      <Card>
        <OfflineQuota query={feed.quota} active={active} refresh={feed.refreshQuota}
          interval={polling ? (feed.downloading ? 5 : 10) : 0} />
      </Card>
      <Card
        flush
        title={driver.shortName + " 云下载任务"}
        description={
          snapshot?.updated_at
            ? `共 ${snapshot.count ?? loaded.length} 项 · 更新于 ${date(snapshot.updated_at)}（删除仅清记录，保留网盘源文件）`
            : "添加磁力或 ed2k 链接到网盘，删除记录不删除网盘源文件"
        }
        actions={
          <>
            <Button
              size="sm"
              disabled={!canAdd}
              onClick={() => {
                openDownload(account.id);
                setError("");
              }}
            >
              <Plus size={13} />
              添加云下载
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={!canManage}
              onClick={() => void clear("COMPLETED")}
            >
              清理已完成
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={!canManage}
              onClick={() => void clear("FAILED")}
            >
              清理失败
            </Button>
            <Button
              variant="ghost"
              size="sm"
              disabled={!active}
              onClick={() => setAuto((v) => !v)}
            >
              {auto ? "暂停轮询" : "恢复轮询"}
            </Button>
            <Button
              variant="ghost"
              size="icon"
              aria-label="刷新云下载列表"
              disabled={!active || busy || query.loading}
              onClick={() => void feed.reload()}
            >
              <RefreshCw size={14} className={query.loading ? "animate-spin" : ""} />
            </Button>
          </>
        }
      >
        <div ref={toolbar} className="space-y-2 border-b border-line px-4 py-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div role="group" aria-label="下载状态" className="flex flex-wrap gap-1">
              {["全部", "下载中", "已完成", "失败"].map(label => (
                <Button key={label} size="sm" variant={filter === label ? "primary" : "ghost"}
                  aria-pressed={filter === label}
                  onClick={() => { setFilter(label); setSelected([]); }}>{label}</Button>
              ))}
            </div>
            <div className="w-full sm:w-64">
              <Input type="search" aria-label="搜索云下载任务" placeholder="搜索任务名称、目录或哈希"
                value={search} onChange={e => { setSearch(e.target.value); setSelected([]); }} />
            </div>
          </div>
          <p className="text-xs text-muted">
            本页 {loaded.length} 项 · 匹配 {tasks.length} 项 · 分类和搜索仅限本页
            {polling ? ` · 每 ${feed.downloading && !stale ? "30 秒" : "5 分钟"}刷新一页` : " · 自动刷新已暂停"}
          </p>
          {snapshot?.updated_at && (
            <div className="flex flex-wrap items-center justify-between gap-2">
              {navigation}
              {lastPage > 1 && (
                <form key={page} className="flex items-center gap-2" onSubmit={event => {
                  event.preventDefault();
                  goToPage(Number(new FormData(event.currentTarget).get("page")));
                }}>
                  <div className="w-24">
                    <Input type="number" name="page" inputMode="numeric" aria-label="云下载页码"
                      min={1} max={lastPage} step={1} required placeholder="页码" disabled={pagingDisabled} />
                  </div>
                  <Button type="submit" variant="secondary" size="sm" disabled={pagingDisabled}>跳转</Button>
                </form>
              )}
            </div>
          )}
        </div>
        {(error || query.error || snapshot?.error) && (
          <p
            role="alert"
            className="mx-4 mt-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn wrap-anywhere"
          >
            {error || query.error || snapshot?.error}
          </p>
        )}
        {notice && (
          <p
            role="status"
            className="mx-4 mt-3 rounded-lg border border-good-line bg-good-soft px-3 py-2 text-xs text-good"
          >
            {notice}
          </p>
        )}

        {!active ? (
          <EmptyState
            icon={DownloadCloud}
            title="账号不可用"
            description="请先恢复该账号的授权后再管理云下载任务。"
          />
        ) : query.loading && !snapshot ? (
          <p className="px-4 py-8 text-center text-xs text-muted">
            正在读取云下载任务…
          </p>
        ) : !tasks.length ? (
          <EmptyState
            icon={DownloadCloud}
            title={loaded.length ? "本页没有匹配的云下载任务" : "当前页没有云下载任务"}
            description={loaded.length ? "请切换页码，或调整分类和搜索条件。" : "点击右上角「添加云下载」提交磁力或 ed2k 链接。"}
          />
        ) : (
          <>
            {currentSelection.length > 0 && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-subtle/60 px-4 py-2 text-xs">
                <span className="font-medium text-ink">
                  已选 {currentSelection.length} 项
                </span>
                <div className="flex items-center gap-2">
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => setSelected([])}
                  >
                    取消选择
                  </Button>
                  <Button
                    variant="danger"
                    size="sm"
                    disabled={!canManage}
                    onClick={() => void remove(currentSelection)}
                  >
                    <Trash2 size={12} />
                    删除选中记录
                  </Button>
                </div>
              </div>
            )}
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-line text-[11px] font-medium text-muted">
                    <th className="w-9 px-4 py-2.5">
                      <Input
                        type="checkbox"
                        aria-label="全选本页云下载"
                        checked={allSelected}
                        onChange={(e) =>
                          setSelected(
                            e.target.checked
                              ? tasks.map((t) => t.info_hash)
                              : [],
                          )
                        }
                      />
                    </th>
                    <th className="px-2 py-2.5">任务名称</th>
                    <th className="px-3 py-2.5 whitespace-nowrap">状态</th>
                    <th className="w-36 px-3 py-2.5 whitespace-nowrap">进度</th>
                    <th className="px-3 py-2.5 whitespace-nowrap">大小</th>
                    <th className="px-4 py-2.5 text-right whitespace-nowrap">操作</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-line">
                  {tasks.map((t) => {
                    const [label, tone] = statuses[t.status] || statuses.UNKNOWN;
                    const checked = currentSelection.includes(t.info_hash);
                    const id = t.wp_path_id;
                    const submittedPath = !id && submittedPaths.has(t.info_hash);
                    return (
                      <tr key={t.info_hash} className="hover:bg-subtle/40">
                        <td className="px-4 py-3 align-middle">
                          <Input
                            type="checkbox"
                            aria-label={`选择 ${t.name || t.info_hash}`}
                            checked={checked}
                            onChange={(e) =>
                              setSelected(
                                e.target.checked
                                  ? [...currentSelection, t.info_hash]
                                  : currentSelection.filter((x) => x !== t.info_hash),
                              )
                            }
                          />
                        </td>
                        <td className="max-w-[360px] px-2 py-3 align-middle">
                          <div className="truncate text-[13px] font-medium text-ink" title={t.name || t.info_hash}>
                            {t.name || t.info_hash}
                          </div>
                          <div className="mt-0.5 font-mono text-[11px] text-muted">
                            {t.added_at ? date(t.added_at) : t.info_hash.slice(0, 12)}
                          </div>
                          <div className="mt-1 flex flex-wrap items-center gap-1 text-[11px] text-muted">
                            <span className="wrap-anywhere">{submittedPath ? "提交目录" : "保存目录"} · {destination(t)}</span>
                            {active && id && t.status === "COMPLETED" && supportsOrganizer(account) &&
                              <a className="text-accent hover:underline" href={href("storage/files", {account_id:account.id, parent_id:id})}>在网盘中打开</a>}
                            {id && !known.has(id) ? (
                              <button disabled={!!resolving} className="cursor-pointer text-accent hover:underline"
                                onClick={() => void resolvePath(id)}>
                                {resolving === id ? "查询中…" : "查询路径"}
                              </button>
                            ) : (id || submittedPath) && (
                              <button className="cursor-pointer text-accent hover:underline"
                                onClick={() => void copyPath(destination(t))}>复制路径</button>
                            )}
                          </div>
                        </td>
                        <td className="px-3 py-3 align-middle">
                          <Badge tone={tone} dot>
                            {label}
                          </Badge>
                        </td>
                        <td className="px-3 py-3 align-middle">
                          {t.percent_done !== null ? (
                            <div className="space-y-1">
                              <span className="font-mono text-[11px] text-secondary tabular-nums">
                                {Math.round(t.percent_done)}%
                              </span>
                              <Progress
                                max={100}
                                value={t.percent_done}
                                tone={t.status === "COMPLETED" ? "good" : "accent"}
                              />
                            </div>
                          ) : (
                            <span className="text-muted">—</span>
                          )}
                        </td>
                        <td className="px-3 py-3 align-middle font-mono text-secondary tabular-nums">
                          {bytes(t.size_bytes)}
                        </td>
                        <td className="px-4 py-3 text-right align-middle">
                          <Button
                            variant="ghost"
                            size="sm"
                            disabled={!canManage}
                            onClick={() => void remove([t.info_hash])}
                          >
                            删除
                          </Button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </>
        )}
        {tasks.length > 10 && lastPage > 1 && (
          <div className="flex justify-center border-t border-line px-4 py-3">{navigation}</div>
        )}
      </Card>

      {overview?.recovery?.held && <p className="text-sm text-warn">维护或恢复保护中，暂不可添加下载。</p>}
    </div>
  );
}
