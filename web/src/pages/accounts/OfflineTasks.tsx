import { useRef, useState } from "react";
import { ApiError } from "../../api";
import type { Account, Directory, OfflineAddResult, OfflineTask, OfflineTaskPage } from "../../api";
import { useConsole } from "../../lib/console";
import { bytes, date } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { DirectoryBrowser } from "../../components/domain/DirectoryBrowser";
import { Badge, type Tone } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { Field, Input, Textarea } from "../../components/ui/FormControls";
import { Progress } from "../../components/ui/Progress";

const statuses: Record<OfflineTask["status"], [string, Tone]> = {
  PENDING: ["等待分配", "neutral"], DOWNLOADING: ["下载中", "info"],
  COMPLETED: ["已完成", "good"], FAILED: ["失败", "danger"], UNKNOWN: ["状态未知", "warn"],
};
const lines = (text: string) => text.split(/\r?\n/).map((v) => v.trim()).filter(Boolean);

export function OfflineTasks({ account }: { account: Account }) {
  const { call, seconds } = useConsole();
  const path = `/api/v1/accounts/${account.id}/offline-tasks`;
  const [page, setPage] = useState(1), [auto, setAuto] = useState(true);
  const [draft, setDraft] = useState(""), [directory, setDirectory] = useState<Directory>({ id: "0", name: "根目录", path: "/" });
  const [browser, setBrowser] = useState(false), [busy, setBusy] = useState(false);
  const [selected, setSelected] = useState<string[]>([]), [error, setError] = useState(""), [notice, setNotice] = useState("");
  const [batch, setBatch] = useState<{ urls: string[]; results: OfflineAddResult[] } | null>(null);
  const [submitted, setSubmitted] = useState("");
  const [uncertain, setUncertain] = useState(false);
  const locked = useRef(false);
  const active = account.status === "ACTIVE";
  const query = usePollingQuery<OfflineTaskPage>(call, active ? `${path}?page=${page}` : null, seconds && auto && !busy ? Math.max(15, seconds) : 0);
  const snapshot = query.data, tasks = snapshot?.tasks || [];
  const currentSelection = selected.filter((id) => tasks.some((t) => t.info_hash === id));
  const stale = !!(query.error || snapshot?.error), canManage = active && !busy && !stale && !!snapshot?.updated_at;
  const urls = lines(draft), fingerprint = JSON.stringify([urls, directory.id]);
  const failed = batch?.results.filter((r) => !r.success) || [];

  function begin() {
    if (locked.current || !active) return false;
    locked.current = true; setBusy(true); setError(""); setNotice("");
    return true;
  }
  function finish() { locked.current = false; setBusy(false); }
  async function add() {
    if (!urls.length || urls.length > 115 || fingerprint === submitted || !begin()) return;
    setSubmitted(fingerprint); setBatch(null); setUncertain(false);
    try {
      const result = await call<{ results: OfflineAddResult[] }>(path, "POST", { urls, wp_path_id: directory.id });
      setBatch({ urls, results: result.results });
      const accepted = result.results.filter((r) => r.success).length;
      setNotice(`已添加 ${accepted} 项，失败 ${result.results.length - accepted} 项`);
      if (accepted === urls.length) setDraft("");
      setSelected([]);
      await query.reload();
    } catch (e) {
      if (e instanceof ApiError && ([400, 409, 429].includes(e.status) || ["offline_rejected", "offline_busy"].includes(e.code))) {
        setSubmitted(""); setError(String(e));
      } else {
        setUncertain(true);
        setError(`${String(e)}。请刷新并核对任务列表，确认未添加后再允许重新提交。`);
      }
    }
    finally { finish(); }
  }
  async function remove(hashes: string[]) {
    if (!canManage || !hashes.length || !begin()) return;
    try {
      if (!await confirmAction(`删除账号「${account.name}」的 ${hashes.length} 项云下载任务记录？已下载的网盘文件会保留。`)) return;
      const rejected: string[] = [];
      let firstError = "";
      for (const hash of hashes) {
        try { await call(`${path}/${encodeURIComponent(hash)}`, "DELETE"); }
        catch (e) { rejected.push(hash); firstError ||= String(e); }
      }
      setSelected(rejected);
      setNotice(`已删除 ${hashes.length - rejected.length} 项任务记录${rejected.length ? `，${rejected.length} 项未确认删除` : ""}；网盘文件已保留`);
      if (firstError) setError(firstError);
      await query.reload();
    } finally { finish(); }
  }
  async function clear(scope: "COMPLETED" | "FAILED") {
    if (!canManage || !begin()) return;
    const label = scope === "COMPLETED" ? "已完成" : "失败";
    try {
      if (!await confirmAction(`清理账号「${account.name}」全部${label}的云下载任务记录（包含其他页）？网盘文件会保留。`)) return;
      await call(`${path}/clear`, "POST", { scope });
      setSelected([]); setNotice(`已清理${label}任务记录；网盘文件已保留`);
      await query.reload();
    } catch (e) { setError(String(e)); }
    finally { finish(); }
  }
  function changePage(value: number) { setPage(value); setSelected([]); }
  return <div className="space-y-5">
    {!active && <p role="alert" className="rounded-lg border border-warn p-3 text-sm text-warn">账号不可用，请先启用账号或更新 OpenAPI 授权。</p>}
    {error && <p role="alert" className="wrap-anywhere text-sm text-danger">{error}</p>}
    {uncertain && fingerprint === submitted && <Button variant="secondary" disabled={busy} onClick={() => {
      setSubmitted(""); setUncertain(false); setError("");
    }}>确认未重复，允许重新提交</Button>}
    {notice && <p role="status" className="wrap-anywhere text-sm text-good">{notice}</p>}
    <Card title="添加云下载任务" description="每行一个链接，支持 HTTP、HTTPS、FTP、magnet 和 ed2k，一次最多 115 项。">
      <form className="space-y-4" onSubmit={(e) => { e.preventDefault(); void add(); }}>
        <Field>下载链接（每行一条）<Textarea aria-label="下载链接（每行一条）" rows={5} maxLength={131072} value={draft} disabled={!active || busy} spellCheck={false} onChange={(e) => setDraft(e.target.value)} /></Field>
        <div className="flex flex-wrap items-center gap-3">
          <p className="min-w-0 wrap-anywhere text-sm text-muted">保存目录：{directory.path} <span className="text-xs">（ID {directory.id}）</span></p>
          <Button type="button" variant="secondary" disabled={!active || busy} onClick={() => setBrowser(true)}>选择保存目录</Button>
        </div>
        {browser && <DirectoryBrowser accountId={account.id} call={call} onClose={() => setBrowser(false)} onSelect={(d) => { setDirectory(d); setBrowser(false); }} />}
        <div className="flex flex-wrap items-center gap-3">
          <Button type="submit" loading={busy} disabled={!active || !urls.length || urls.length > 115 || fingerprint === submitted}>添加任务{urls.length > 0 && `（${urls.length}）`}</Button>
          {urls.length > 115 && <span role="alert" className="text-sm text-warn">一次最多 115 个链接</span>}
        </div>
        {fingerprint === submitted && urls.length > 0 && <p className="text-xs text-muted">这批链接已提交。请核对结果，避免重复添加。</p>}
      </form>
      {batch && <section aria-label="逐条添加结果" className="mt-4 space-y-2 border-t border-line pt-3">
        {batch.results.map((r) => <p key={r.index} className={`wrap-anywhere text-sm ${r.success ? "text-good" : "text-danger"}`}>第 {r.index + 1} 条：{r.message}{!r.success && `（错误码 ${r.code}）`}</p>)}
        {failed.length > 0 && <Button variant="secondary" disabled={busy} onClick={() => {
          setDraft(failed.map((r) => batch.urls[r.index]).join("\n")); setSubmitted(""); setBatch(null);
        }}>仅保留失败链接</Button>}
      </section>}
      <p className="mt-4 text-xs text-muted">下载完成后，由已有的事件或增量同步入库。添加任务不会立即触发全盘扫描。</p>
    </Card>
    <Card title="云下载任务" actions={<Button variant="secondary" loading={query.loading} disabled={!active || busy} onClick={() => void query.reload()}>刷新任务列表</Button>}>
      <div className="mb-3 flex flex-wrap items-center justify-between gap-3">
        <p className="text-sm text-muted">共 {snapshot?.count ?? "未知"} 项 · 第 {page} / {snapshot?.page_count === "0" ? "1" : snapshot?.page_count ?? "未知"} 页</p>
        <Field inline><Input type="checkbox" checked={auto} disabled={!active} onChange={(e) => setAuto(e.target.checked)} />每 15 秒自动刷新</Field>
      </div>
      <p className="mb-3 text-xs text-muted">受全局刷新设置约束；全局关闭时暂停，间隔取全局设置与 15 秒中的较大值。</p>
      {stale && <p role="alert" className="mb-3 wrap-anywhere text-sm text-warn">{query.error || snapshot?.error}{snapshot?.updated_at && "；显示上次成功读取的任务，请刷新后再管理。"}</p>}
      <div className="mb-4 flex flex-wrap gap-2">
        <Button variant="danger" disabled={!canManage || !currentSelection.length} onClick={() => void remove(currentSelection)}>删除选中（{currentSelection.length}）</Button>
        <Button variant="secondary" disabled={!canManage} onClick={() => void clear("COMPLETED")}>清理已完成</Button>
        <Button variant="secondary" disabled={!canManage} onClick={() => void clear("FAILED")}>清理失败</Button>
      </div>
      {tasks.length > 0 && <Field inline><Input type="checkbox" checked={tasks.every((t) => selected.includes(t.info_hash))} disabled={!canManage} onChange={(e) => setSelected(e.target.checked ? tasks.map((t) => t.info_hash) : [])} />选择本页全部任务</Field>}
      <div className="space-y-3">
        {tasks.map((task) => {
          const [label, tone] = statuses[task.status] || statuses.UNKNOWN;
          return <article key={task.info_hash} aria-label={`云下载任务 ${task.name || task.info_hash}`} className="min-w-0 rounded-lg border border-line p-3.5">
            <div className="flex items-start gap-3">
              <Input type="checkbox" aria-label={`选择 ${task.name || task.info_hash}`} checked={selected.includes(task.info_hash)} disabled={!canManage} onChange={(e) => setSelected((ids) => e.target.checked ? [...ids, task.info_hash] : ids.filter((id) => id !== task.info_hash))} />
              <div className="min-w-0 flex-1 space-y-2">
                <div className="flex flex-wrap items-center gap-2"><span className="wrap-anywhere font-medium">{task.name || "未命名任务"}</span><Badge tone={tone}>{label}</Badge></div>
                <p className="text-xs text-muted">{bytes(task.size_bytes)} · 进度 {task.percent_done === null ? "未知" : `${task.percent_done}%`}</p>
                {task.percent_done !== null && <Progress value={task.percent_done} max={100} />}
                <p className="wrap-anywhere text-xs text-muted">添加于 {date(task.added_at)} · 更新于 {date(task.updated_at)}</p>
                <p className="wrap-anywhere font-mono text-xs text-muted">{task.info_hash}</p>
              </div>
              <Button variant="ghost" disabled={!canManage} aria-label={`删除 ${task.name || task.info_hash}`} onClick={() => void remove([task.info_hash])}>删除</Button>
            </div>
          </article>;
        })}
      </div>
      {!tasks.length && <p className="py-5 text-center text-sm text-muted">{query.loading ? "正在读取云下载任务…" : snapshot?.updated_at ? "此页没有云下载任务" : "暂无任务快照"}</p>}
      <div className="mt-4 flex flex-wrap items-center justify-between gap-3">
        <div className="flex gap-2"><Button variant="secondary" disabled={page === 1 || busy || query.loading} onClick={() => changePage(page - 1)}>上一页任务</Button><Button variant="secondary" disabled={!snapshot?.next_page || busy || query.loading} onClick={() => snapshot?.next_page && changePage(Number(snapshot.next_page))}>下一页任务</Button></div>
        <span className="text-xs text-muted">更新于 {date(snapshot?.updated_at || null)}</span>
      </div>
      <p className="mt-3 text-xs text-muted">删除和清理只移除云下载任务记录，保留网盘文件。</p>
    </Card>
  </div>;
}
