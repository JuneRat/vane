import { useMemo, useRef, useState } from "react";
import { FolderOpen } from "lucide-react";
import {
  ApiError,
  type Account,
  type Directory,
  type DirectoryPage,
  type OfflineAddResult,
  type RegisteredDriver,
  type Task,
} from "../../api";
import { useConsole, usePageAction } from "../../lib/console";
import { driverOf, loginDrivers, supportsOfflineDownload } from "../../lib/drivers";
import { href } from "../../lib/router";
import { formatError } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { DirectoryBrowser } from "../../components/domain/DirectoryBrowser";
import { Button } from "../../components/ui/Button";
import { Field, Select, Textarea } from "../../components/ui/FormControls";
import { Modal } from "../../components/ui/Modal";
import { toast } from "../../components/ui/Toast";
import { AccountAuthorization } from "../accounts/AccountsPage";
import { archiveSummary, syncSummary, type OrganizerRules } from "../storage/organizer";

const lines = (text: string) =>
  text
    .split(/\r?\n/)
    .map((v) => v.trim())
    .filter(Boolean);

type Draft = {
  text?: string;
  directory?: Directory;
  uncertain?: boolean;
  failed?: OfflineAddResult[];
  accepted?: number;
  error?: string;
};

const root = { id: "0", name: "根目录", path: "/" };
function remembered(key: string) {
  try {
    return localStorage.getItem(key) || "";
  } catch {
    return "";
  }
}

function outcome(account: Account, directory: Directory, rules?: OrganizerRules, tasks?: Task[]) {
  if (!rules || !tasks) return "尚未核实后续去向，请检查收件箱和同步目录。";
  const matches = rules.rules.filter(
    (r) =>
      !r.manual &&
      !r.retired_at &&
      r.enabled !== false &&
      r.account_id === account.id &&
      r.source_dir_id === directory.id,
  );
  const events =
    driverOf(account).capabilities.events &&
    account.events?.configured &&
    account.events.enabled &&
    !account.events.issue_code;
  if (matches.length > 1) return "多个收件箱使用此目录，请核对整理规则。";
  const rule = matches[0];
  if (rule) {
    if (!rule.config?.auto_execute) return "等待手动整理 · " + rule.name;
    if (!rules.write_enabled) return "整理写入关闭，文件将留在收件箱。";
    if (!rule.baseline_revision || rule.baseline_revision !== rules.write_revision)
      return "自动整理暂停，请先核对存量。";
    if (!events) return "事件不可用，需手动整理。";
    return "新增资源稳定后自动归档至 " + rule.target_dir_path + " · " + archiveSummary(tasks, rule);
  }
  if (rules.next) return "收件箱列表未完整加载，请核对后续去向。";
  const sync = syncSummary(tasks, account.id, directory.path);
  if (!sync) return "仅保存到网盘 · 不在同步范围内";
  return (events ? "事件发现后 · " : "事件不可用，需手动同步 · ") + sync;
}

type Props = { requested: import("../../lib/console").DownloadTarget | null; onClose: () => void };
export function DownloadDialog({ requested, onClose }: Props) {
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [last, setLast] = useState("");
  if (requested === null) return null;
  return (
    <Composer
      initial={typeof requested === "string" ? requested || last || remembered("vane_download_account") : requested.accountId}
      target={typeof requested === "string" ? undefined : requested.directory}
      drafts={drafts}
      save={(id, draft) => setDrafts((old) => ({ ...old, [id]: draft }))}
      close={(id) => {
        setLast(id);
        onClose();
      }}
    />
  );
}

function Composer({
  initial, target,
  drafts,
  save,
  close,
}: {
  initial: string;
  target?: Directory;
  drafts: Record<string, Draft>;
  save: (id: string, draft: Draft) => void;
  close: (id: string) => void;
}) {
  const { call, overview, downloadReceipt } = useConsole();
  const accounts = usePollingQuery<Account[]>(call, "/api/v1/accounts");
  const { act } = usePageAction(accounts.reload);
  const [selected, select] = useState<string | null>(initial || null);
  const [authorizing, authorize] = useState(false);
  const catalog = usePollingQuery<RegisteredDriver[]>(call, authorizing ? "/api/v1/drivers" : null);
  const drivers = loginDrivers(catalog.data).filter(d => d.capabilities.offlineDownload);
  const eligible = accounts.data?.filter((a) => a.status === "ACTIVE" && supportsOfflineDownload(a)) ?? [];
  const id = selected ?? (eligible.length === 1 ? eligible[0].id : "");
  // Freeze the initial choice so a background refresh cannot redirect a draft.
  if (accounts.data && selected === null) select(id);
  const account = eligible.find((a) => a.id === id);
  const tasks = usePollingQuery<Task[]>(call, account ? "/api/v1/sync-tasks" : null);
  const inboxes = usePollingQuery<OrganizerRules>(call, account ? "/api/v1/organizer/rules" : null);
  const destinations = inboxes.data?.rules.filter(
    (rule) => !rule.manual && rule.account_id === id && rule.enabled !== false && !rule.retired_at,
  );
  const syncTasks = (tasks.data ?? []).filter((t) => t.account_id === id && !t.source_task_id && t.enabled);
  const [browser, setBrowser] = useState(false);
  const [busy, setBusy] = useState(false);
  const locked = useRef(false);
  const [preset, setPreset] = useState(target);
  const saved = drafts[id];
  const current = id === initial && preset && !saved?.text && !saved?.uncertain
    ? { ...saved, directory: preset } : saved ?? {};
  const { text: draft = "", uncertain, failed = [], error } = current;
  const update = (patch: Draft) => {
    if (id === initial) setPreset(undefined);
    save(id, { ...current, ...patch });
  };
  const rememberedId = useMemo(() => remembered("vane_download_dir_" + id), [id]);
  const verify = account && !current.directory && rememberedId && rememberedId !== "0";
  const check = usePollingQuery<DirectoryPage>(
    call,
    verify
      ? `/api/v1/accounts/${id}/directories?` +
          new URLSearchParams({ parent_id: rememberedId, offset: "0", limit: "1" })
      : null,
  );
  const checked = check.data?.current;
  const directory =
    current.directory ??
    (verify && checked?.id === rememberedId && checked.path && !check.error ? checked : undefined);
  const destination = account && directory ? outcome(account, directory,
    inboxes.error ? undefined : inboxes.data, tasks.error ? undefined : tasks.data) : "";
  const downloadUrl = href("storage/downloads", { account_id: id });
  const setDirectory = (directory: Directory) => update({ directory });
  const closeAdd = () => close(id);
  const urls = lines(draft);
  const canAdd =
    !!account && !!directory && !accounts.error && !!overview && !overview.recovery?.held && !uncertain;
  function choose(next: string) {
    if (!id && draft && !drafts[next]?.text) {
      save(next, { text: draft });
      save("", {});
    }
    select(next);
    setBrowser(false);
  }
  async function add() {
    if (!canAdd || !directory || !urls.length || urls.length > 115 || locked.current) return;
    if(new Set(urls).size!==urls.length){toast("链接重复，请去重后提交",true);return;}
    locked.current = true;
    setBusy(true);
    try {
      const { results } = await call<{ results: OfflineAddResult[] }>(
        `/api/v1/accounts/${id}/offline-tasks`,
        "POST",
        {
          urls,
          wp_path_id: directory.id,
        },
      );
      const failures = results.filter((r) => !r.success);
      if (
        results.length !== urls.length ||
        new Set(results.map((r) => r.index)).size !== urls.length ||
        results.some((r) => typeof r.success !== "boolean" || !Number.isInteger(r.index) || !urls[r.index])
      ) {
        throw new Error("下载回执不完整");
      }
      const accepted = results.length - failures.length;
      const notice = `已添加 ${accepted} 项，失败 ${failures.length} 项 · ${directory.path} · ${destination}`;
      save(
        id,
        failures.length
          ? { directory, accepted, text: failures.map((r) => urls[r.index]).join("\n"), failed: failures }
          : {},
      );
      if (accepted) {
        try {
          localStorage.setItem("vane_download_dir_" + id, directory.id);
          localStorage.setItem("vane_download_account", id);
        } catch {
          /* Storage may be disabled. */
        }
        const shown = downloadReceipt.current?.({ accountId: id, directory, results, notice });
        if (!shown && !failures.length) toast(notice, false, { href: downloadUrl, label: "查看下载" });
      }
      if (!failures.length) closeAdd();
    } catch (e) {
      const rejected =
        e instanceof ApiError &&
        ([400, 409, 429].includes(e.status) || ["offline_rejected", "offline_busy"].includes(e.code));
      save(id, { text: draft, directory, uncertain: !rejected, error: formatError(e) });
    } finally {
      locked.current = false;
      setBusy(false);
    }
  }
  return (
    <>
      <Modal
        title="添加云下载任务"
        description="每行一条链接，单次最多 115 条"
        size="md"
        onClose={() => !busy && closeAdd()}
      >
        <div className="space-y-4">
          <div className="flex flex-wrap items-center gap-2">
            <Select
              className="min-w-0 flex-1"
              aria-label="投递账号"
              value={account?.id || ""}
              disabled={busy || !eligible.length}
              onChange={(e) => choose(e.target.value)}
            >
              {!account && (
                <option value="" disabled>
                  {id ? "原账号不可用，请重新选择" : "请选择下载账号"}
                </option>
              )}
              {eligible.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.name}
                </option>
              ))}
            </Select>
            <Button
              variant="secondary"
              size="sm"
              disabled={busy || !accounts.data || !overview || !!overview.recovery?.held}
              onClick={() => authorize(true)}
            >
              添加网盘账号
            </Button>
          </div>
          {accounts.error && <p role="alert">{accounts.error}</p>}
          {overview?.recovery?.held && <p role="alert">维护或恢复保护中，暂不可添加下载。</p>}
          {account && (
            <fieldset className="min-w-0 space-y-2" disabled={busy || uncertain}>
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-subtle/40 px-3 py-2 text-xs">
                <div className="min-w-0">
                  <span className="text-muted">保存目录：</span>
                  <code className="font-mono text-ink wrap-anywhere">
                    {directory?.path ||
                      (!verify ? "请选择保存位置" : check.loading ? "正在核对上次目录…" : "上次目录无法确认，请重新选择")}
                  </code>
                </div>
                <Button type="button" variant="secondary" size="sm" onClick={() => setBrowser((v) => !v)}>
                  <FolderOpen size={13} />
                  {browser ? "收起目录" : "选择目录"}
                </Button>
              </div>

              {directory && <p className="text-xs text-secondary wrap-anywhere">{destination}</p>}
              {account.events?.coverage_gap && (
                <p className="text-xs text-warn">事件覆盖有缺口，遗漏的文件需手动检查。</p>
              )}
              {inboxes.error ? (
                <p className="text-xs text-warn">收件箱读取失败，仍可手动选择目录。</p>
              ) : (
                !!destinations?.length && (
                  <div className="space-y-2 text-xs">
                    <p>整理收件箱 · 下载完成后按对应规则处理</p>
                    {destinations.map((rule) => (
                      <Button
                        key={rule.id}
                        type="button"
                        size="sm"
                        variant={directory?.id === rule.source_dir_id ? "primary" : "secondary"}
                        disabled={busy}
                        onClick={() => {
                          setDirectory({
                            id: rule.source_dir_id,
                            name: rule.name,
                            path: rule.source_dir_path,
                          });
                          setBrowser(false);
                        }}
                      >
                        {rule.name} · {rule.source_dir_path}
                      </Button>
                    ))}
                  </div>
                )
              )}
              {syncTasks.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                  <span className="text-muted">快捷同步目录：</span>
                  {syncTasks.map((t) => {
                    const activeDir = directory?.id === t.remote_root_id;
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
                        <span className="font-mono text-[10px] opacity-75">{t.remote_root_path}</span>
                      </button>
                    );
                  })}
                </div>
              )}
              <Button type="button" size="sm" variant="ghost" onClick={() => {
                setDirectory(root);
                setBrowser(false);
              }}>保存到网盘根目录</Button>
            </fieldset>
          )}

          {account && browser && !busy && !uncertain && (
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
              autoCapitalize="none"
              spellCheck={false}
              autoComplete="off"
              className="font-mono text-xs"
              value={draft}
              disabled={busy || uncertain || !accounts.data}
              placeholder="magnet:?xt=urn:btih:..."
              onChange={(e) => update({ text: e.target.value, failed: [], error: "" })}
            />
          </Field>

          {uncertain && <p role="alert">上次提交结果未知，请先核对列表，确认未添加后再允许重提。<a href={downloadUrl} className="text-accent underline" onClick={closeAdd}>查看下载</a></p>}
          {error && (
            <p
              role="alert"
              className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere"
            >
              {error}
            </p>
          )}

          {failed.length > 0 && (
            <div className="space-y-1.5 rounded-lg border border-warn-line bg-warn-soft p-3 text-xs text-warn">
              <p className="font-medium">已添加 {current.accepted} 项，失败 {failed.length} 项。输入框仅保留失败链接。<a href={downloadUrl} className="text-accent underline" onClick={closeAdd}>查看下载</a></p>
              <ul className="space-y-1">
                {failed.map((r) => (
                  <li key={r.index} className="wrap-anywhere">
                    第 {r.index + 1} 行：{r.message}（{r.code}）
                  </li>
                ))}
              </ul>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-end gap-2 bg-surface pt-2 max-md:sticky max-md:bottom-0">
            {uncertain && (
              <Button
                type="button"
                variant="secondary"
                onClick={() => {
                  update({ uncertain: false, error: "" });
                }}
              >
                已核对，允许重提
              </Button>
            )}
            <Button type="button" variant="secondary" disabled={busy} onClick={closeAdd}>
              关闭
            </Button>
            <Button
              type="button"
              loading={busy}
              disabled={!canAdd || !urls.length || urls.length > 115}
              onClick={() => void add()}
            >
              提交添加（{urls.length}）
            </Button>
          </div>
        </div>
      </Modal>
      {authorizing &&
        (drivers.length > 0 ? (
          <AccountAuthorization
            list={accounts.data}
            drivers={drivers}
            act={act}
            onClose={() => authorize(false)}
            onCreated={(created) => {
              authorize(false);
              if (created) {
                if (created !== id && draft && !uncertain && !failed.length && !drafts[created]?.text) {
                  save(created, { text: draft });
                  save(id, { ...current, text: "" });
                }
                select(created);
                setBrowser(false);
              }
            }}
          />
        ) : (
          <Modal title="添加网盘账号" onClose={() => authorize(false)}>
            {catalog.error || (catalog.data ? "暂无支持云下载的扫码驱动。" : "正在读取驱动…")}
          </Modal>
        ))}
    </>
  );
}
