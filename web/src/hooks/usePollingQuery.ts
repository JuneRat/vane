import { formatError } from "../lib/format";
import { useCallback, useEffect, useRef, useState } from "react";
import type { Call } from "../api";
export function usePollingQuery<T>(
  call: Call,
  path: string | null,
  seconds = 0,
  revision?: string | number,
  stopWhen?: (value: T) => boolean,
) {
  const identity = JSON.stringify([path, revision]);
  const [snapshot, setSnapshot] = useState<{
      identity: string;
      data: T;
      at: string;
    } | null>(null),
    [failure, setFailure] = useState<{ identity: string; message: string } | null>(null),
    [loadingPath, setLoadingPath] = useState<string | null>(null);
  const sequence = useRef(0),
    inflight = useRef<AbortController | null>(null);
  const reload = useCallback(async () => {
    if (!path) return;
    const seq = ++sequence.current;
    inflight.current?.abort();
    const controller = new AbortController();
    inflight.current = controller;
    setLoadingPath(path);
    try {
      const data = await call<T>(path, "GET", undefined, controller.signal);
      if (seq === sequence.current) {
        setSnapshot({ identity, data, at: new Date().toISOString() });
        setFailure(null);
      }
    } catch (e) {
      if (seq === sequence.current && !controller.signal.aborted)
        setFailure({ identity, message: formatError(e) });
    } finally {
      if (seq === sequence.current) {
        setLoadingPath(null);
        inflight.current = null;
      }
    }
  }, [call, path, identity]);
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
  const data = snapshot?.identity === identity ? snapshot.data : undefined;
  const stopped = data !== undefined && !!stopWhen?.(data);
  useEffect(() => {
    if (!seconds || !path || stopped) return;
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
  }, [reload, seconds, path, stopped]);
  const invalidate = useCallback(() => {
    ++sequence.current;
    inflight.current?.abort();
    inflight.current = null;
    setLoadingPath(null);
  }, []);
  return {
    data,
    at: snapshot?.identity === identity ? snapshot.at : null,
    error: failure?.identity === identity ? failure.message : "",
    loading: path !== null && loadingPath === path,
    reload,
    invalidate,
  };
}
