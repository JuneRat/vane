import { formatError } from "./format";
import { createContext, useContext, useCallback, useState } from "react";
import type { Call, Overview, Action, BrowserSession } from "../api";
import { toast } from "../components/ui/Toast";
export type TaskSource = {accountId:string; version:number; directory:import("../api").Directory; key:string};
export type SpaceSnapshot = {version:number; total:string; used:string; at:string|null};
export type DownloadTarget = string | { accountId: string; directory: import("../api").Directory };
export type DownloadReceipt = {
  accountId: string;
  directory: import("../api").Directory;
  results: import("../api").OfflineAddResult[];
  notice: string;
};
export const ConsoleContext = createContext<{
  spaces: Map<string,SpaceSnapshot>;
  taskSource: React.RefObject<TaskSource|null>;
  openDownload: (target: DownloadTarget) => void;
  downloadReceipt: React.RefObject<((receipt: DownloadReceipt) => boolean) | null>;
  call: Call;
  session: BrowserSession;
  updateSession: (session: BrowserSession) => void;
  signal: AbortSignal;
  seconds: number;
  idlePaused: boolean;
  overview?: Overview;
  refresh: () => Promise<unknown>;
} | null>(null);
export function useConsole() {
  const context = useContext(ConsoleContext);
  if (!context) throw new Error("Missing console provider");
  return context;
}
export function usePageAction(reload: () => Promise<unknown>) {
  const { refresh } = useConsole();
  const [revision, setRevision] = useState(0);
  const act = useCallback<Action>(
    async (fn, message) => {
      try {
        const value = await fn();
        const notice = typeof value === "string" ? value : message;
        if (notice) toast(notice);
        setRevision((v) => v + 1);
        await Promise.all([reload(), refresh()]);
      } catch (e) {
        toast(formatError(e), true);
      }
    },
    [reload, refresh],
  );
  return { act, revision };
}
