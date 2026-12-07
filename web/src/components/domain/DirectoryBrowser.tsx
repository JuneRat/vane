import { Select, Input, Field } from "../ui/FormControls";
import { Button } from "../ui/Button";
import { Modal } from "../ui/Modal";
import type { Directory, DirectoryPage } from "../../api";
import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { base, type Account, type Call, type Task } from "../../api";
import { Check, ChevronRight, Folder, FolderOpen, RefreshCw } from "lucide-react";

export function DirectoryBrowser({
  accountId,
  call,
  rootConstraint,
  onSelect,
  onClose,
}: {
  accountId: string;
  call: Call;
  rootConstraint?: { id: string; path: string };
  onSelect: (directory: Directory, relative: string) => void;
  onClose: () => void;
}) {
  const [page, setPage] = useState<DirectoryPage | null>(null),
    [error, setError] = useState(""),
    [loading, setLoading] = useState(false),
    [offsets, setOffsets] = useState(["0"]);
  const request = useRef(0),
    inflight = useRef<AbortController | null>(null);
  const rootId = rootConstraint?.id;
  const browse = useCallback(
    async (id: string, cursors = ["0"]) => {
      const seq = ++request.current;
      inflight.current?.abort();
      const controller = new AbortController();
      inflight.current = controller;
      setLoading(true);
      setError("");
      setPage(null);
      try {
        const result = await call<DirectoryPage>(
          `${base}/accounts/${accountId}/directories?` +
            new URLSearchParams({
              parent_id: id,
              offset: cursors.at(-1)!,
              limit: "100",
            }),
          "GET",
          undefined,
          controller.signal,
        );
        if (rootId && !result.breadcrumbs.some((d) => d.id === rootId))
          throw new Error("目录不属于当前任务");
        if (seq === request.current) {
          setPage(result);
          setOffsets(cursors);
        }
      } catch (e) {
        if (seq === request.current && !controller.signal.aborted)
          setError(String(e));
      } finally {
        if (seq === request.current) setLoading(false);
      }
    },
    [accountId, call, rootId],
  );
  useEffect(() => {
    const sequence = request;
    void browse(rootId || "0");
    return () => {
      ++sequence.current;
      inflight.current?.abort();
    };
  }, [browse, rootId]);

  const crumbs =
    page?.breadcrumbs.slice(
      rootConstraint
        ? page.breadcrumbs.findIndex((d) => d.id === rootConstraint.id)
        : 0,
    ) || [];

  return (
    <section
      aria-label={rootConstraint ? "扫描目录选择" : "网盘目录选择"}
      className="space-y-3 rounded-xl border border-line bg-subtle/30 p-3.5"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Button
            variant="secondary"
            size="sm"
            type="button"
            disabled={loading}
            onClick={() => void browse(rootConstraint?.id || "0")}
          >
            <RefreshCw size={13} className={loading ? "animate-spin" : ""} />
            {rootConstraint ? "回到任务根目录" : "回到网盘根目录"}
          </Button>
        </div>
        <Button variant="ghost" size="sm" type="button" onClick={onClose}>
          收起
        </Button>
      </div>

      {loading && (
        <p className="py-4 text-center text-xs text-muted" role="status">
          正在读取网盘目录…
        </p>
      )}
      {error && (
        <p className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn wrap-anywhere" role="alert">
          {error}
        </p>
      )}
      {page && (
        <>
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-surface px-3 py-2">
            <nav
              className="flex min-w-0 flex-wrap items-center gap-1 text-xs"
              aria-label="网盘路径"
            >
              {crumbs.map((d, index) => (
                <Fragment key={d.id}>
                  {index > 0 && <ChevronRight size={13} className="text-muted" aria-hidden="true" />}
                  <button
                    type="button"
                    aria-current={index === crumbs.length - 1 ? "location" : undefined}
                    onClick={() => void browse(d.id)}
                    className="cursor-pointer rounded px-1.5 py-0.5 font-medium text-secondary hover:bg-subtle hover:text-ink aria-[current=location]:bg-accent-soft aria-[current=location]:text-accent"
                  >
                    <span className="wrap-anywhere">{d.name || "根目录"}</span>
                  </button>
                </Fragment>
              ))}
            </nav>
            <Button
              type="button"
              size="sm"
              onClick={() =>
                onSelect(
                  page.current,
                  crumbs
                    .slice(1)
                    .map((d) => d.name)
                    .join("/") || "/",
                )
              }
            >
              <Check size={13} />
              {rootConstraint ? "使用此扫描目录" : "选择当前目录"}
            </Button>
          </div>

          <p className="font-mono text-[11px] text-muted wrap-anywhere">
            当前路径：{page.current.path}
          </p>

          <ul className="max-h-64 divide-y divide-line overflow-y-auto rounded-lg border border-line bg-surface">
            {page.directories.map((d) => (
              <li key={d.id}>
                <button
                  type="button"
                  onClick={() => void browse(d.id)}
                  className="flex w-full cursor-pointer items-center gap-2.5 px-3 py-2 text-left text-[13px] text-ink transition-colors hover:bg-subtle"
                >
                  <Folder size={15} className="shrink-0 text-accent" />
                  <span className="min-w-0 flex-1 truncate">{d.name}</span>
                  <ChevronRight size={14} className="shrink-0 text-muted" />
                </button>
              </li>
            ))}
            {!page.directories.length && (
              <li className="px-3 py-6 text-center text-xs text-muted">
                此目录没有子目录
              </li>
            )}
          </ul>

          {(offsets.length > 1 || page.next_offset) && (
            <div className="flex items-center justify-end gap-2">
              <Button
                variant="secondary"
                size="sm"
                type="button"
                disabled={offsets.length === 1}
                onClick={() => void browse(page.current.id, offsets.slice(0, -1))}
              >
                上一页目录
              </Button>
              <Button
                variant="secondary"
                size="sm"
                type="button"
                disabled={!page.next_offset}
                onClick={() =>
                  page.next_offset &&
                  void browse(page.current.id, [...offsets, page.next_offset])
                }
              >
                下一页目录
              </Button>
            </div>
          )}
        </>
      )}
    </section>
  );
}

type RootSelection = Pick<
  Task,
  "account_id" | "remote_root_id" | "remote_root_path"
>;

export function DirectoryPicker({
  accounts,
  value,
  call,
  onChange,
}: {
  accounts: Account[];
  value: RootSelection;
  call: Call;
  onChange: (fields: RootSelection) => void;
}) {
  const [open, setOpen] = useState(false);
  const change = (patch: Partial<RootSelection>) =>
    onChange({ ...value, ...patch });
  return (
    <div className="space-y-3.5 md:col-span-2">
      <div className="grid grid-cols-1 gap-3.5 md:grid-cols-3">
        <Field>
          <span>115 账号</span>
          <Select
            aria-label="账号"
            name="account"
            required
            value={value.account_id}
            onChange={(e) => {
              change({
                account_id: e.target.value,
                remote_root_id: "0",
                remote_root_path: "/",
              });
              setOpen(false);
            }}
          >
            {!accounts.length && <option value="">请先添加存储源</option>}
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name}
              </option>
            ))}
          </Select>
        </Field>
        <Field>
          <span>远端根路径</span>
          <Input
            name="remote"
            required
            className="font-mono"
            value={value.remote_root_path}
            onChange={(e) => change({ remote_root_path: e.target.value })}
          />
        </Field>
        <Field>
          <span>远端根目录 ID</span>
          <div className="flex w-full items-center gap-2">
            <Input
              aria-label="远端根目录 ID"
              name="rid"
              required
              className="font-mono"
              value={value.remote_root_id}
              onChange={(e) => change({ remote_root_id: e.target.value })}
            />
            <Button
              variant="secondary"
              type="button"
              disabled={!value.account_id}
              onClick={() => setOpen(true)}
            >
              <FolderOpen size={14} />
              浏览目录
            </Button>
          </div>
        </Field>
      </div>
      {open && (
        <Modal
          title="选择 115 网盘根目录"
          description="浏览并选定同步任务的远端目录"
          size="md"
          onClose={() => setOpen(false)}
        >
          <DirectoryBrowser
            key={value.account_id}
            accountId={value.account_id}
            call={call}
            onClose={() => setOpen(false)}
            onSelect={(d) => {
              change({ remote_root_id: d.id, remote_root_path: d.path });
              setOpen(false);
            }}
          />
        </Modal>
      )}
    </div>
  );
}
