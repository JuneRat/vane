import { visibleTimeout } from "./visibleTimeout";
import { formatError } from "../../lib/format";
import { Input, Field } from "../ui/FormControls";
import { useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import {
  ApiError,
  base,
  type Account,
  type Action,
  type Call,
} from "../../api";
import { Button } from "../ui/Button";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Open115AppIdInline, type Open115Settings } from "./Open115AppIdInline";
import { QrCode, RefreshCw } from "lucide-react";

type Session = { id: string; qr?: string; expires: number; state: string };

const stateLabels: Record<string, string> = {
  pending: "等待 115 手机端扫码…",
  scanned: "已扫码，请在手机端确认授权",
  confirmed: "正在保存授权…",
  authorized: "授权成功",
  exchanged: "授权成功",
  expired: "二维码已过期，请重新生成",
  failed: "授权失败，请重试",
};

export function QrAuthFlow({
  account,
  call,
  act,
  onCreated,
  kind = "openapi",
  name, onNameChange, onActiveChange,
  onNavigateSettings,
}: {
  account?: Account;
  call: Call;
  act: Action;
  onCreated?: (createdId?: string) => void;
  name?: string;
  onNameChange?: (name: string) => void;
  onActiveChange?: (active: boolean) => void;
  kind?: "openapi" | "events";
  onNavigateSettings?: () => void;
}) {
  const settings = usePollingQuery<Open115Settings>(
    call,
    kind === "openapi" ? `${base}/settings/115` : null,
  );
  const [session, setSession] = useState<Session | null>(null),
    [error, setError] = useState(""),
    [busy, setBusy] = useState(false),
    [remaining, setRemaining] = useState(0);
  const canvas = useRef<HTMLCanvasElement>(null),
    generation = useRef(0),
    cancelPending = useRef<(() => Promise<unknown>) | null>(null),
    complete = useRef({ act, onCreated });
  complete.current = { act, onCreated };

  useEffect(
    () => () => {
      ++generation.current;
      void cancelPending.current?.().catch(() => {});
    },
    [],
  );

  useEffect(() => {
    if (canvas.current && session?.qr)
      void QRCode.toCanvas(canvas.current, session.qr, {
        width: 210,
        margin: 2,
      })
        .then(() => canvas.current?.removeAttribute("style"))
        .catch(() => setError("二维码绘制失败"));
  }, [session?.qr]);

  const id = session?.id, deadline = session?.expires;
  useEffect(() => {
    if (!deadline || !session?.qr) return;
    let cancel: (() => void) | undefined;
    const tick = () => {
      const left = Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
      setRemaining(left);
      if (left) cancel = visibleTimeout(tick, 1000);
    };
    tick();
    return () => cancel?.();
  }, [deadline, session?.qr]);

  const activeSession = busy || !!session?.qr;
  useEffect(() => {
    onActiveChange?.(activeSession);
    return () => onActiveChange?.(false);
  }, [activeSession, onActiveChange]);

  useEffect(() => {
    if (!id || !deadline) return;
    let active = true,
      delay = 2000;
    let cancelTimer: () => void;
    const poll = async () => {
      if (Date.now() >= deadline) {
        cancelPending.current = null;
        if (active)
          setSession((s) => s && { ...s, state: "expired", qr: undefined });
        return;
      }
      try {
        const data =
          kind === "events"
            ? await call<{ status: string; error?: string | null }>(
                `${base}/accounts/${account?.id}/events/qr/${id}`,
                "POST",
              )
            : await call<{ state: string; error?: string; account_id?: string }>(
                `${base}/accounts/115/poll`,
                "POST",
                { session_id: id },
              );
        if (!active) return;
        const state = "status" in data ? data.status : data.state;
        if (["confirmed", "exchanged", "failed", "expired"].includes(state))
          cancelPending.current = null;
        setSession(
          (s) =>
            s && {
              ...s,
              state,
              qr: ["authorized", "exchanged", "failed", "expired"].includes(state)
                ? undefined
                : s.qr,
            },
        );
        setError(data.error || "");
        delay = 2000;
        if (["authorized", "exchanged"].includes(state)) {
          void complete.current.act(
            async () => {
              complete.current.onCreated?.("state" in data ? data.account_id : undefined);
            },
            kind === "events" ? "事件授权已完成" : "115 授权成功",
          );
          return;
        }
        if (["expired", "failed"].includes(state)) return;
      } catch (e) {
        if (!active) return;
        if (
          e instanceof ApiError &&
          e.status < 500 &&
          ![408, 429].includes(e.status)
        ) {
          setError(formatError(e));
          setSession(null);
          return;
        }
        setError("轮询暂时中断，正在重试…");
        delay = Math.min(delay * 2, 12000);
      }
      if (active)
        cancelTimer = visibleTimeout(
          () => void poll(),
          Math.min(delay, Math.max(0, deadline - Date.now())),
        );
    };
    cancelTimer = visibleTimeout(() => void poll(), 2000);
    return () => {
      active = false;
      cancelTimer();
    };
  }, [id, deadline, call, kind, account?.id]);

  const started = useRef<string | undefined>(undefined);
  const autoStart = useRef(start);
  autoStart.current = start;
  const appId = settings.data?.app_id;
  useEffect(() => {
    if (account || !appId || !name?.trim() || busy || started.current === appId) return;
    return visibleTimeout(() => void autoStart.current(), 500);
  }, [appId, account, name, busy]);

  async function start() {
    started.current = appId ?? undefined;
    const seq = ++generation.current;
    setError("");
    setBusy(true);
    try {
      if (cancelPending.current) {
        await cancelPending.current();
        if (seq !== generation.current) return;
        cancelPending.current = null;
      }
      setSession(null);
      let next: Session;
      if (kind === "events") {
        const s = await call<{
          session_id: string;
          qrcode: string;
          expires_in: number;
        }>(`${base}/accounts/${account?.id}/events/qr`, "POST");
        next = {
          id: s.session_id,
          qr: s.qrcode,
          expires: Date.now() + s.expires_in * 1000,
          state: "pending",
        };
      } else {
        const s = await call<{
          session_id: string;
          qrcode_content: string;
          expires_at: string;
        }>(`${base}/accounts/115/device-code`, "POST", {
          account_name: name,
          target_account_id: account?.id,
        });
        const cancel = () => call(`${base}/accounts/115/device-code/${s.session_id}`, "DELETE");
        if (seq !== generation.current) {
          await cancel();
          return;
        }
        cancelPending.current = cancel;
        next = {
          id: s.session_id,
          qr: s.qrcode_content,
          expires: Date.parse(s.expires_at),
          state: "pending",
        };
      }
      if (seq === generation.current) setSession(next);
    } catch (e) {
      if (seq === generation.current) setError(formatError(e));
    } finally {
      if (seq === generation.current) setBusy(false);
    }
  }

  return (
    <div className="space-y-4">
      {kind === "openapi" &&
        (settings.loading && !settings.data ? (
          <p className="text-xs text-muted">正在读取 115 驱动 App ID 配置…</p>
        ) : (
          <Open115AppIdInline
            value={settings.data}
            call={call}
            mode="auth-guard"
            onNavigateSettings={onNavigateSettings}
            onSaved={async () => {
              await settings.reload();
            }}
          />
        ))}

      <form
        className="flex flex-wrap items-end gap-2.5 sm:flex-nowrap"
        onSubmit={(e) => {
          e.preventDefault();
          void start();
        }}
      >
        {kind === "openapi" && (
          <Field className="w-full flex-1">
            <span>账号名称</span>
            <Input
              required
              maxLength={255}
              disabled={activeSession || session?.state === "confirmed"}
              value={name}
              placeholder="例如：主 115 网盘"
              onChange={(e) => onNameChange?.(e.target.value)}
            />
          </Field>
        )}
        <Button
          type="submit"
          loading={busy}
          disabled={session?.state === "confirmed" || (kind === "openapi" && !settings.data?.app_id)}
        >
          {session ? <RefreshCw size={14} /> : <QrCode size={14} />}
          {session
            ? "重新生成二维码"
            : kind === "events"
              ? "扫码授权事件同步"
              : "生成授权二维码"}
        </Button>
      </form>

      {kind === "openapi" && session?.state === "pending" && <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={async () => {
        setBusy(true);
        try {
          await cancelPending.current?.();
          cancelPending.current = null;
          setSession(null);
        } catch (e) { setError(formatError(e)); }
        finally { setBusy(false); }
      }}>取消本次授权</Button>}
      {session?.qr && (
        <div className="flex flex-col items-center rounded-xl border border-line bg-subtle/40 p-5">
          <div className="rounded-xl bg-white p-2.5 shadow-sm">
            <canvas
              ref={canvas}
              className="block max-w-full"
              aria-label={kind === "events" ? "115 事件授权二维码" : "115 OpenAPI 授权二维码"}
            />
          </div>
          <p className="mt-3 font-mono text-xs text-muted tabular-nums">
            剩余有效期 {remaining} 秒
          </p>
        </div>
      )}

      {session && (
        <p role="status" className="text-xs font-medium text-secondary">
          {stateLabels[session.state] || session.state}
        </p>
      )}
      {(error || settings.error) && (
        <p
          role="alert"
          className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere"
        >
          {error || settings.error}
        </p>
      )}
    </div>
  );
}
