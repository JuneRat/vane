import { formatError } from "../lib/format";
import { useCallback, useRef, useState } from "react";
import type { Action } from "../api";
import { toast } from "../components/ui/Toast";
export function useAsyncAction(after: () => Promise<unknown>, onError?: (message: string) => void) {
  const [busy, setBusy] = useState(false),
    running = useRef(false),
    afterRef = useRef(after);
  afterRef.current = after;
  const act = useCallback<Action>(async (fn, message) => {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    try {
      const result = await fn();
      const notice = typeof result === "string" ? result : message;
      if (notice) toast(notice);
      await afterRef.current();
    } catch (e) {
      if (onError) onError(formatError(e));
      else toast(formatError(e), true);
    } finally {
      running.current = false;
      setBusy(false);
    }
  }, [onError]);
  return { act, busy };
}
