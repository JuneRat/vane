import { useEffect, useRef, useState } from "react";
import type { Account, Call, OfflineTask, OfflineTaskPage, OfflineAddResult } from "../../api";
import type { QuotaSnapshot } from "./OfflineQuota";
import { formatError } from "../../lib/format";

type Read<T> = { data?: T; loading: boolean; error: string };
type Feed = {
  list: Read<OfflineTaskPage>;
  quota: Read<QuotaSnapshot>;
  downloading: boolean;
};
const empty = (): Feed => ({
  list: { loading: false, error: "" },
  quota: { loading: false, error: "" },
  downloading: false,
});
export const downloading = (t: OfflineTask) => t.status === "DOWNLOADING" || t.status === "PENDING";

const minute = 60_000;

// Keep a single timer per open workbench. An automatic list tick reads one
// page, even when the operator has loaded many pages for local search.
function watchDownloads(call: Call, base: string, publish: (state: Feed) => void) {
  const pages = new Map<number, OfflineTaskPage>();
  const pending = new Set<string>();
  function remember(hash: string) {
    pending.delete(hash);
    if (pending.size >= 1024) pending.delete(pending.values().next().value!);
    pending.add(hash);
  }
  let state = empty(), enabled = false, disposed = false;
  let timer: number | undefined, cursor = 0;
  let listAt = 0, quotaAt = 0, refreshAt = Infinity;
  let list: AbortController | undefined, quota: AbortController | undefined;
  const visible = () => !disposed && document.visibilityState === "visible";
  function update(partial: Partial<Feed>) {
    state = { ...state, ...partial };
    if (!disposed) publish(state);
  }
  function schedule() {
    window.clearTimeout(timer);
    if (!visible()) return;
    const fast = state.downloading;
    const listDelay = fast && !state.list.error && !state.list.data?.error ? 30_000 : 5 * minute;
    const listDue = list || (!enabled && listAt) ? Infinity : listAt + listDelay;
    const quotaDeadline = Number.isFinite(refreshAt) ? refreshAt : quotaAt + (fast ? 5 : 10) * minute;
    const quotaDue = quota || (!enabled && quotaAt) ? Infinity : quotaDeadline;
    const next = Math.min(listDue, quotaDue);
    if (!Number.isFinite(next)) return;
    timer = window.setTimeout(() => {
      if (!visible()) return;
      const now = Date.now();
      if (listDue <= now) {
        const active = [...pages.values()].filter(p => p.tasks.some(downloading));
        const page = active.length ? active[cursor++ % active.length].page : 1;
        void readList(page);
      }
      if (quotaDue <= now) void readQuota(refreshAt <= now);
      schedule();
    }, Math.max(0, next - Date.now()));
  }
  function requestQuotaSoon() {
    refreshAt = Math.min(refreshAt, Date.now() + minute);
  }
  async function readQuota(force: boolean) {
    if (!visible() || quota) return;
    const controller = quota = new AbortController();
    update({ quota: { ...state.quota, loading: true, error: "" } });
    const deadline = refreshAt;
    try {
      const data = await call<QuotaSnapshot>(base + "/offline-quota", force ? "POST" : "GET", undefined, controller.signal);
      if (controller.signal.aborted) return;
      update({ quota: { data, loading: false, error: "" } });
    } catch (e) {
      if (controller.signal.aborted) return;
      update({ quota: { ...state.quota, loading: false, error: formatError(e) } });
    } finally {
      if (quota === controller) {
        quota = undefined;
        quotaAt = Date.now();
        if (deadline === refreshAt && deadline <= quotaAt) refreshAt = Infinity;
        schedule();
      }
    }
  }
  async function readList(page = 1, reset = false) {
    if (!visible()) return;
    if (list && !reset) return;
    list?.abort();
    const controller = list = new AbortController();
    update({ list: { ...state.list, loading: true, error: "" } });
    try {
      const data = await call<OfflineTaskPage>(base + "/offline-tasks?page=" + page, "GET", undefined, controller.signal);
      if (controller.signal.aborted) return;
      if (data.error) {
        update({ list: { data: state.list.data ?? data, loading: false, error: data.error } });
        return;
      }
      if (reset) pages.clear();
      // Inserts at the top can move a row between pages. Prefer the newest observation.
      const fresh = new Set(data.tasks.map(t => t.info_hash));
      for (const [index, previous] of pages) {
        if (index !== page) pages.set(index, { ...previous, tasks: previous.tasks.filter(t => !fresh.has(t.info_hash)) });
      }
      pages.set(page, data);
      for (const task of data.tasks) {
        if (downloading(task)) remember(task.info_hash);
        else if (task.status !== "UNKNOWN" && pending.delete(task.info_hash) && task.status === "COMPLETED")
          requestQuotaSoon();
      }
      if (!data.next_page) for (const key of pages.keys()) if (key > page) pages.delete(key);
      const rows = new Map<string, OfflineTask>();
      for (const snapshot of pages.values())
        for (const task of snapshot.tasks) if (!rows.has(task.info_hash)) rows.set(task.info_hash, task);
      const tasks = [...rows.values()];
      const last = [...pages.values()].at(-1)!;
      update({ downloading: tasks.some(downloading), list: {
        loading: false, error: "", data: { ...data, tasks, next_page: last.next_page },
      } });
    } catch (e) {
      if (!controller.signal.aborted) update({ list: { ...state.list, loading: false, error: formatError(e) } });
    } finally {
      if (list === controller) {
        list = undefined;
        listAt = Date.now();
        schedule();
      }
    }
  }
  function refresh() {
    if (!visible()) return;
    void readList(1, true);
    void readQuota(false);
  }
  function visibility() {
    if (!visible()) {
      list?.abort();
      quota?.abort();
      list = quota = undefined;
      update({ list: { ...state.list, loading: false }, quota: { ...state.quota, loading: false } });
    }
    schedule();
  }
  refresh();
  window.addEventListener("vane:refresh", refresh);
  document.addEventListener("visibilitychange", visibility);
  return {
    enable(auto: boolean) { enabled = auto; schedule(); },
    reload() {
      if (!visible()) listAt = 0;
      return readList(1, true);
    },
    more: () => state.list.data?.next_page && readList(Number(state.list.data.next_page)),
    refreshQuota: () => readQuota(true),
    submitted(results: OfflineAddResult[]) {
      if (results.some(r => r.success)) {
        requestQuotaSoon();
        for (const r of results) if (r.success && r.info_hash) remember(r.info_hash);
      }
      schedule();
    },
    dispose() {
      disposed = true;
      visibility();
      window.removeEventListener("vane:refresh", refresh);
      document.removeEventListener("visibilitychange", visibility);
    },
  };
}

export function useDownloadFeed(account: Account, call: Call, auto: boolean) {
  const watcher = useRef<ReturnType<typeof watchDownloads> | null>(null);
  const [state, setState] = useState(empty);
  const active = account.status === "ACTIVE";
  const version = account.token_version;
  useEffect(() => {
    setState(empty());
    if (!active) return;
    const current = watchDownloads(call, "/api/v1/accounts/" + account.id, setState);
    watcher.current = current;
    return () => {
      current.dispose();
      watcher.current = null;
    };
  }, [active, account.id, call, version]);
  useEffect(() => { watcher.current?.enable(auto); }, [active, account.id, call, version, auto]);
  return {
    ...state,
    reload: () => watcher.current?.reload(),
    more: () => watcher.current?.more(),
    refreshQuota: () => watcher.current?.refreshQuota(),
    submitted: (results: OfflineAddResult[]) => watcher.current?.submitted(results),
  };
}
