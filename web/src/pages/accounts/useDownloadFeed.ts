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
export const downloading = (t: Pick<OfflineTask, "status">) => t.status === "DOWNLOADING" || t.status === "PENDING";

const minute = 60_000;

// Keep a single timer per open workbench. An automatic list tick reads one
// page, always the one currently displayed.
function watchDownloads(call: Call, base: string, publish: (state: Feed) => void) {
  let currentPage = 1;
  const pending = new Set<string>();
  function remember(hash: string) {
    pending.delete(hash);
    if (pending.size >= 1024) pending.delete(pending.values().next().value!);
    pending.add(hash);
  }
  let state = empty(), enabled = false, idle = false, disposed = false;
  let timer: number | undefined;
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
    if (idle && !fast) return;
    const listDelay = fast && !state.list.error && !state.list.data?.error ? 30_000 : 5 * minute;
    const listDue = list || (!enabled && listAt) ? Infinity : listAt + listDelay;
    const quotaDeadline = Number.isFinite(refreshAt) ? refreshAt : quotaAt + (fast ? 5 : 10) * minute;
    const quotaDue = quota || (!enabled && quotaAt) ? Infinity : quotaDeadline;
    const next = Math.min(listDue, quotaDue);
    if (!Number.isFinite(next)) return;
    timer = window.setTimeout(() => {
      if (!visible()) return;
      const now = Date.now();
      if (listDue <= now) void readList();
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
  async function readList(page = currentPage, replace = false) {
    if (!visible()) return;
    if (list && !replace) return;
    list?.abort();
    const controller = list = new AbortController();
    update({ list: { ...state.list, loading: true, error: "" } });
    try {
      const fetchPage = (index: number) =>
        call<OfflineTaskPage>(base + "/offline-tasks?page=" + index, "GET", undefined, controller.signal);
      let data = await fetchPage(page);
      if (controller.signal.aborted) return;
      // A deletion can shrink the list while its last page is open.
      const last = Math.max(1, Number(data.page_count));
      if (!data.error && data.page_count !== null && page > last) {
        data = await fetchPage(last);
        if (controller.signal.aborted) return;
      }
      if (data.error) {
        update({ list: { data: state.list.data ?? data, loading: false, error: data.error } });
        return;
      }
      currentPage = data.page;
      for (const task of data.tasks) {
        if (downloading(task)) remember(task.info_hash);
        else if (task.status !== "UNKNOWN" && pending.delete(task.info_hash) && task.status === "COMPLETED")
          requestQuotaSoon();
      }
      update({ downloading: data.tasks.some(downloading), list: { loading: false, error: "", data } });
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
    void readList(currentPage, true);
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
    enable(auto: boolean, paused: boolean) {
      const resume = idle && !paused && !state.downloading && auto;
      enabled = auto;
      idle = paused;
      if (resume) void readList();
      schedule();
    },
    reload(page = currentPage) {
      if (!visible()) {
        currentPage = page;
        listAt = 0;
        return;
      }
      return readList(page, true);
    },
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

export function useDownloadFeed(account: Account, call: Call, auto: boolean, idle: boolean) {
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
  useEffect(() => { watcher.current?.enable(auto, idle); }, [active, account.id, call, version, auto, idle]);
  return {
    ...state,
    reload: (page?: number) => watcher.current?.reload(page),
    refreshQuota: () => watcher.current?.refreshQuota(),
    submitted: (results: OfflineAddResult[]) => watcher.current?.submitted(results),
  };
}
