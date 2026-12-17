import { formatError } from "../../lib/format";
import { useRef, useState } from "react";
import { ApiError } from "../../api";
import type {
  Account,
  Directory,
  OfflineAddResult,
  OfflineTask,
  OfflineTaskPage,
  Task,
} from "../../api";
import { driverOf } from "../../lib/drivers";
import { useConsole } from "../../lib/console";
import { bytes, date } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { DirectoryBrowser } from "../../components/domain/DirectoryBrowser";
import { Badge, type Tone } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { Modal } from "../../components/ui/Modal";
import { EmptyState } from "../../components/ui/EmptyState";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { Field, Input, Textarea } from "../../components/ui/FormControls";
import { Progress } from "../../components/ui/Progress";
import { DownloadCloud, FolderOpen, Plus, RefreshCw, Trash2 } from "lucide-react";

const statuses: Record<OfflineTask["status"], [string, Tone]> = {
  PENDING: ["等待分配", "neutral"],
  DOWNLOADING: ["下载中", "info"],
  COMPLETED: ["已完成", "good"],
  FAILED: ["失败", "danger"],
  UNKNOWN: ["状态未知", "warn"],
};
const lines = (text: string) =>
  text
    .split(/\r?\n/)
    .map((v) => v.trim())
    .filter(Boolean);

export function OfflineTasks({
  account,
  syncTasks = [],
}: {
  account: Account;
  syncTasks?: Task[];
}) {
  const { call, seconds } = useConsole();
  const driver = driverOf(account.driver_kind);
  const path = `/api/v1/accounts/${account.id}/offline-tasks`;
  const [page, setPage] = useState(1),
    [auto, setAuto] = useState(true);
  const [addOpen, setAddOpen] = useState(false);
  const [draft, setDraft] = useState(""),
    [directory, setDirectory] = useState<Directory>({
      id: "0",
      name: "根目录",
      path: "/",
    });
  const [browser, setBrowser] = useState(false),
    [busy, setBusy] = useState(false);
  const [selected, setSelected] = useState<string[]>([]),
    [error, setError] = useState(""),
    [notice, setNotice] = useState("");
  const [batch, setBatch] = useState<{
    urls: string[];
    results: OfflineAddResult[];
  } | null>(null);
  const [submitted, setSubmitted] = useState("");
  const [uncertain, setUncertain] = useState(false);
  const locked = useRef(false);

  const active = account.status === "ACTIVE";
  const inboxes = usePollingQuery<import("../storage/organizer").OrganizerRules>(
    call, active && addOpen ? "/api/v1/organizer/rules" : null, 0, account.id,
  );
  const destinations = inboxes.data?.rules.filter(rule =>
    rule.account_id === account.id && rule.enabled !== false && !rule.retired_at
  );
  const query = usePollingQuery<OfflineTaskPage>(
    call,
    active ? `${path}?page=${page}` : null,
    seconds && auto && !busy ? Math.max(15, seconds) : 0,
    account.token_version,
  );
  const snapshot = query.data,
    tasks = snapshot?.tasks || [];
  const currentSelection = selected.filter((id) =>
    tasks.some((t) => t.info_hash === id),
  );
  const stale = !!(query.error || snapshot?.error),
    canManage = active && !busy && !stale && !!snapshot?.updated_at;
  const urls = lines(draft),
    fingerprint = JSON.stringify([urls, directory.id]);
  const failed = batch?.results.filter((r) => !r.success) || [];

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
  async function add() {
    if (!urls.length || urls.length > 115 || fingerprint === submitted || !begin())
      return;
    setSubmitted(fingerprint);
    setBatch(null);
    setUncertain(false);
    try {
      const result = await call<{ results: OfflineAddResult[] }>(path, "POST", {
        urls,
        wp_path_id: directory.id,
      });
      setBatch({ urls, results: result.results });
      const accepted = result.results.filter((r) => r.success).length;
      setNotice(`已添加 ${accepted} 项，失败 ${result.results.length - accepted} 项`);
      if (accepted === urls.length) {
        setDraft("");
        setAddOpen(false);
      }
      setSelected([]);
      await query.reload();
    } catch (e) {
      if (
        e instanceof ApiError &&
        ([400, 409, 429].includes(e.status) ||
          ["offline_rejected", "offline_busy"].includes(e.code))
      ) {
        setSubmitted("");
        setError(formatError(e));
      } else {
        setUncertain(true);
        setError(
          `${formatError(e)}。请刷新并核对任务列表，确认未添加后再允许重新提交。`,
        );
      }
    } finally {
      finish();
    }
  }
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
      await query.reload();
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
      await query.reload();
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
      <Card
        flush
        title="115 云下载任务"
        description={
          snapshot?.updated_at
            ? `共 ${snapshot.count ?? tasks.length} 项 · 更新于 ${date(snapshot.updated_at)}（删除仅清记录，保留网盘源文件）`
            : "添加磁力或 ed2k 链接到 115 云下载，删除记录不删除网盘源文件"
        }
        actions={
          <>
            <Button
              size="sm"
              disabled={!active}
              onClick={() => {
                setAddOpen(true);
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
              disabled={!active || query.loading}
              onClick={() => void query.reload()}
            >
              <RefreshCw size={14} className={query.loading ? "animate-spin" : ""} />
            </Button>
          </>
        }
      >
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
            description="请先恢复该 115 账号的 OpenAPI 授权后再管理云下载任务。"
          />
        ) : query.loading && !snapshot ? (
          <p className="px-4 py-8 text-center text-xs text-muted">
            正在读取云下载任务…
          </p>
        ) : !tasks.length ? (
          <EmptyState
            icon={DownloadCloud}
            title="当前页没有云下载任务"
            description="点击右上角「添加云下载」提交磁力或 ed2k 链接。"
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
            <div className="flex items-center justify-between border-t border-line px-4 py-3 text-xs text-muted">
              <span className="font-mono tabular-nums">
                第 {page} 页{snapshot?.page_count ? ` / ${snapshot.page_count}` : ""}
              </span>
              <div className="flex items-center gap-1.5">
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={page <= 1 || query.loading}
                  onClick={() => {
                    setSelected([]);
                    setPage((p) => Math.max(1, p - 1));
                  }}
                >
                  上一页
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={!snapshot?.next_page || query.loading}
                  onClick={() => {
                    setSelected([]);
                    setPage((p) => p + 1);
                  }}
                >
                  下一页
                </Button>
              </div>
            </div>
          </>
        )}
      </Card>

      {addOpen && (
        <Modal
          title="添加云下载任务"
          description={`投递到 [${driver.name}] ${account.name} · 每行一条磁力或 ed2k 链接（单次最多 115 条）`}
          size="md"
          onClose={() => !busy && setAddOpen(false)}
        >
          <div className="space-y-4">
            <div className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-subtle/40 px-3 py-2 text-xs">
                <div className="min-w-0">
                  <span className="text-muted">保存目录：</span>
                  <code className="font-mono text-ink wrap-anywhere">{directory.path}</code>
                </div>
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  onClick={() => setBrowser((v) => !v)}
                >
                  <FolderOpen size={13} />
                  {browser ? "收起目录" : "选择目录"}
                </Button>
              </div>

              {inboxes.error ? <p className="text-xs text-warn">收件箱读取失败，仍可手动选择目录。</p> :
                !!destinations?.length && <div className="space-y-2 text-xs">
                  <p>整理收件箱 · 下载完成后按对应规则处理</p>
                  {destinations.map(rule => <Button key={rule.id} type="button" size="sm"
                    variant={directory.id === rule.source_dir_id ? "primary" : "secondary"}
                    disabled={busy} onClick={() => {
                      setDirectory({id:rule.source_dir_id, name:rule.name, path:rule.source_dir_path});
                      setBrowser(false);
                    }}>{rule.name} · {rule.source_dir_path}</Button>)}
                  <p className="text-muted">仅选择保存位置。已开启自动归档的规则可能在下载完成后移动文件。</p>
                </div>}
              {syncTasks.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                  <span className="text-muted">快捷同步目录：</span>
                  {syncTasks.map((t) => {
                    const activeDir = directory.id === t.remote_root_id;
                    return (
                      <button
                        key={t.id}
                        type="button"
                        onClick={() => {
                          setDirectory({
                            id: t.remote_root_id,
                            name: t.name,
                            path: t.remote_root_path,
                          });
                          setBrowser(false);
                        }}
                        className={`inline-flex cursor-pointer items-center gap-1 rounded-md border px-2 py-0.5 font-medium transition-colors ${
                          activeDir
                            ? "border-accent-line bg-accent-soft text-accent"
                            : "border-line bg-surface text-secondary hover:border-line-strong hover:text-ink"
                        }`}
                      >
                        <span>{t.name}</span>
                        <span className="font-mono text-[10px] opacity-75">
                          {t.remote_root_path}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            {browser && (
              <DirectoryBrowser
                accountId={account.id}
                call={call}
                onClose={() => setBrowser(false)}
                onSelect={(d) => {
                  setDirectory(d);
                  setBrowser(false);
                }}
              />
            )}

            <Field>
              <span>下载链接（共 {urls.length} 条）</span>
              <Textarea
                rows={5}
                className="font-mono text-xs"
                value={draft}
                disabled={busy}
                placeholder="magnet:?xt=urn:btih:..."
                onChange={(e) => setDraft(e.target.value)}
              />
            </Field>

            {uncertain && fingerprint === submitted && !error && (
              <p role="alert">上次提交结果未知，请先核对列表，确认未添加后再允许重提。</p>
            )}
            {error && (
              <p role="alert" className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere">
                {error}
              </p>
            )}

            {failed.length > 0 && (
              <div className="space-y-1.5 rounded-lg border border-warn-line bg-warn-soft p-3 text-xs text-warn">
                <p className="font-medium">以下 {failed.length} 项添加失败：</p>
                <ul className="space-y-1">
                  {failed.map((r) => (
                    <li key={r.index} className="wrap-anywhere">
                      第 {r.index + 1} 行：{r.message}（{r.code}）
                    </li>
                  ))}
                </ul>
              </div>
            )}

            <div className="flex items-center justify-end gap-2 pt-1">
              {uncertain && fingerprint === submitted && (
                <Button
                  type="button"
                  variant="secondary"
                  onClick={() => {
                    setSubmitted("");
                    setUncertain(false);
                    setError("");
                  }}
                >
                  已核对，允许重提
                </Button>
              )}
              <Button
                type="button"
                variant="secondary"
                disabled={busy}
                onClick={() => setAddOpen(false)}
              >
                关闭
              </Button>
              <Button
                type="button"
                loading={busy}
                disabled={!urls.length || urls.length > 115 || fingerprint === submitted}
                onClick={() => void add()}
              >
                提交添加（{urls.length}）
              </Button>
            </div>
          </div>
        </Modal>
      )}
    </div>
  );
}
