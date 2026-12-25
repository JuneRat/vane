import { useEffect, useRef, useState } from "react";
import type { Call } from "../api";

// Results belong to one draft/sample snapshot. Edits discard results immediately
// and abort in-flight work; a late response cannot replace the current preview.
export function useRulePreview<T>(call: Call, path: string, snapshot: unknown, automatic?: () => unknown) {
  const key = JSON.stringify(snapshot);
  const request = useRef<AbortController | null>(null);
  const [state, setState] = useState<{ key: string; busy: boolean; result?: T; error?: string }>({ key, busy: false });
  if (state.key !== key) setState({ key, busy: false });
  useEffect(() => () => { request.current?.abort(); }, [key]);
  const run = async (body: () => unknown) => {
    if (request.current && !request.current.signal.aborted) return;
    const controller = new AbortController();
    request.current = controller;
    setState({ key, busy: true });
    try {
      const result = await call<T>(path, "POST", body(), controller.signal);
      if (!controller.signal.aborted) setState({ key, busy: false, result });
    } catch (error) {
      if (!controller.signal.aborted) setState({ key, busy: false, error: error instanceof Error ? error.message : "试跑失败，请重试" });
    } finally {
      if (request.current === controller) request.current = null;
    }
  };
  const refresh = useRef<() => void>(() => {});
  useEffect(() => { refresh.current = () => { if (automatic) void run(automatic); }; });
  const enabled = !!automatic;
  useEffect(() => {
    if (!enabled) return;
    const timer = window.setTimeout(() => refresh.current(), 60);
    return () => window.clearTimeout(timer);
  }, [key, enabled]);
  return {
    busy: state.key === key && state.busy,
    result: state.key === key ? state.result : undefined,
    error: state.key === key ? state.error : undefined,
    run,
  };
}
