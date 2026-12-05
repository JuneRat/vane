import { Select, Input, Field } from "../ui/FormControls";
import { Button } from "../ui/Button";
import type { Directory, DirectoryPage } from "../../api";
import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { base, type Account, type Call, type Task } from "../../api";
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
      className="my-3 rounded-lg border border-line p-3.5"
    >
      <div className="my-3 flex flex-wrap items-center gap-2.5">
        <Button
          variant="secondary"
          type="button"
          disabled={loading}
          onClick={() => void browse(rootConstraint?.id || "0")}
        >
          {rootConstraint ? "读取任务根目录" : "读取网盘根目录"}
        </Button>
        <Button variant="ghost" type="button" onClick={onClose}>
          关闭目录选择
        </Button>
      </div>
      {loading && (
        <p className="my-2.5 wrap-anywhere text-muted" role="status">
          正在读取目录…
        </p>
      )}
      {error && (
        <p className="my-2.5 wrap-anywhere text-muted" role="alert">
          {error}
        </p>
      )}
      {page && (
        <>
          <nav
            className="my-3 flex flex-wrap items-center gap-2.5"
            aria-label="网盘路径"
          >
            {crumbs.map((d, index) => (
              <Fragment key={d.id}>
                {index > 0 && <span className="text-muted" aria-hidden="true">/</span>}
                <Button
                  variant="ghost"
                  type="button"
                  aria-current={index === crumbs.length - 1 ? "location" : undefined}
                  onClick={() => void browse(d.id)}
                >
                  <span className="min-w-0 wrap-anywhere whitespace-normal">{d.name || "根目录"}</span>
                </Button>
              </Fragment>
            ))}
          </nav>
          <p className="my-2.5 wrap-anywhere text-muted">
            <code className="font-mono text-xs whitespace-normal wrap-anywhere">
              {page.current.path}
            </code>
          </p>
          <Button
            type="button"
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
            {rootConstraint ? "使用此扫描目录" : "选择当前目录"}
          </Button>
          <ul className="max-h-72 list-none overflow-y-auto p-0">
            {page.directories.map((d) => (
              <li className="my-1.5" key={d.id}>
                <Button
                  variant="ghost"
                  type="button"
                  onClick={() => void browse(d.id)}
                >
                  <span className="min-w-0 wrap-anywhere whitespace-normal">打开 {d.name}</span>
                </Button>
              </li>
            ))}
          </ul>
          {!page.directories.length && (
            <p className="my-2.5 wrap-anywhere text-muted">此页没有子目录。</p>
          )}
          {(offsets.length > 1 || page.next_offset) && <div className="my-3 flex flex-wrap items-center gap-2.5">
            <Button
              variant="secondary"
              type="button"
              disabled={offsets.length === 1}
              onClick={() => void browse(page.current.id, offsets.slice(0, -1))}
            >
              上一页目录
            </Button>
            <Button
              variant="secondary"
              type="button"
              disabled={!page.next_offset}
              onClick={() =>
                page.next_offset &&
                void browse(page.current.id, [...offsets, page.next_offset])
              }
            >
              下一页目录
            </Button>
          </div>}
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
    <>
      <Field>
        账号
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
          {!accounts.length && <option value="">请先添加 115 账号</option>}
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name}
            </option>
          ))}
        </Select>
      </Field>
      <Field>
        远端根目录 ID
        <Input
          name="rid"
          required
          value={value.remote_root_id}
          onChange={(e) => change({ remote_root_id: e.target.value })}
        />
      </Field>
      <Field>
        远端根路径
        <Input
          name="remote"
          required
          value={value.remote_root_path}
          onChange={(e) => change({ remote_root_path: e.target.value })}
        />
      </Field>
      <div>
        <Button
          variant="secondary"
          type="button"
          disabled={!value.account_id}
          onClick={() => setOpen(true)}
        >
          浏览网盘目录
        </Button>
        {open && (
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
        )}
      </div>
    </>
  );
}
