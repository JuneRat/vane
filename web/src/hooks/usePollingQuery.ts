import { useCallback, useEffect, useRef, useState } from "react";
import type { Call } from "../api";
export function usePollingQuery<T>(
  call: Call,
  path: string | null,
  seconds = 0,
) {
  const [snapshot, setSnapshot] = useState<{
      path: string;
      data: T;
      at: string;
    } | null>(null),
    [error, setError] = useState(""),
    [loading, setLoading] = useState(false);
  const sequence = useRef(0),
    inflight = useRef<AbortController | null>(null);
  const reload = useCallback(async () => {
    if (!path) return;
    const seq = ++sequence.current;
    inflight.current?.abort();
    const controller = new AbortController();
    inflight.current = controller;
    setLoading(true);
    try {
      const data = await call<T>(path, "GET", undefined, controller.signal);
      if (seq === sequence.current) {
        setSnapshot({ path, data, at: new Date().toISOString() });
        setError("");
      }
    } catch (e) {
      if (seq === sequence.current && !controller.signal.aborted)
        setError(String(e));
    } finally {
      if (seq === sequence.current) {
        setLoading(false);
        inflight.current = null;
      }
    }
  }, [call, path]);
  useEffect(() => {
    const seq = sequence;
    const refresh = () => void reload();
    addEventListener("vane:refresh", refresh);
    void reload();
    return () => {
      removeEventListener("vane:refresh", refresh);
      ++seq.current;
      inflight.current?.abort();
      inflight.current = null;
    };
  }, [reload]);
  useEffect(() => {
    if (!seconds || !path) return;
    const refresh = () => {
      if (document.visibilityState === "visible" && !inflight.current)
        void reload();
    };
    const timer = setInterval(refresh, seconds * 1000);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [reload, seconds, path]);
  const invalidate = useCallback(() => {
    ++sequence.current;
    inflight.current?.abort();
    inflight.current = null;
  }, []);
  return {
    data: snapshot?.path === path ? snapshot.data : undefined,
    at: snapshot?.path === path ? snapshot.at : null,
    error,
    loading,
    reload,
    invalidate,
  };
}
