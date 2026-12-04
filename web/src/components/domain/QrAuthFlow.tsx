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
import type { Open115Settings } from "../../pages/SettingsPage";
type Session = { id: string; qr?: string; expires: number; state: string };
export function QrAuthFlow({
  account,
  call,
  act,
  onCreated,
  kind = "openapi",
}: {
  account?: Account;
  call: Call;
  act: Action;
  onCreated?: () => void;
  kind?: "openapi" | "events";
}) {
  const settings = usePollingQuery<Open115Settings>(call, kind === "openapi" ? `${base}/settings/115` : null);
  const [session, setSession] = useState<Session | null>(null),
    [error, setError] = useState(""),
    [busy, setBusy] = useState(false),
    [remaining, setRemaining] = useState(0),
    [name, setName] = useState(account?.name || "");
  const canvas = useRef<HTMLCanvasElement>(null),
    generation = useRef(0),
    complete = useRef({ act, onCreated });
  complete.current = { act, onCreated };
  useEffect(
    () => () => {
      ++generation.current;
    },
    [],
  );
  useEffect(() => {
    if (canvas.current && session?.qr)
      void QRCode.toCanvas(canvas.current, session.qr, {
        width: 220,
        margin: 2,
      })
        .then(() => canvas.current?.removeAttribute("style"))
        .catch(() => setError("二维码绘制失败"));
  }, [session?.qr]);
  useEffect(() => {
    if (!session) return;
    const tick = () =>
      setRemaining(
        Math.max(0, Math.ceil((session.expires - Date.now()) / 1000)),
      );
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [session]);
  const id = session?.id,
    deadline = session?.expires;
  useEffect(() => {
    if (!id || !deadline) return;
    let active = true,
      delay = 2000;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      if (Date.now() >= deadline) {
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
            : await call<{ state: string; error?: string }>(
                `${base}/accounts/115/poll`,
                "POST",
                { session_id: id },
              );
        if (!active) return;
        const state = "status" in data ? data.status : data.state;
        setSession(
          (s) =>
            s && {
              ...s,
              state,
              qr: ["authorized", "exchanged", "failed", "expired"].includes(
                state,
              )
                ? undefined
                : s.qr,
            },
        );
        setError(data.error || "");
        delay = 2000;
        if (["authorized", "exchanged"].includes(state)) {
          void complete.current.act(
            async () => {
              complete.current.onCreated?.();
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
          setError(String(e));
          return;
        }
        setError("轮询暂时中断，正在重试…");
        delay = Math.min(delay * 2, 12000);
      }
      if (active)
        timer = setTimeout(
          () => void poll(),
          Math.min(delay, Math.max(0, deadline - Date.now())),
        );
    };
    timer = setTimeout(() => void poll(), 2000);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [id, deadline, call, kind, account?.id]);
  async function start() {
    const seq = ++generation.current;
    setSession(null);
    setError("");
    setBusy(true);
    try {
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
        next = {
          id: s.session_id,
          qr: s.qrcode_content,
          expires: Date.parse(s.expires_at),
          state: "pending",
        };
      }
      if (seq === generation.current) setSession(next);
    } catch (e) {
      if (seq === generation.current) setError(String(e));
    } finally {
      if (seq === generation.current) setBusy(false);
    }
  }
  const labels: Record<string, string> = {
    pending: "等待扫码",
    waiting: "等待扫码",
    scanned: "已扫码，请在手机确认",
    confirmed: "正在保存授权",
    authorized: "授权完成",
    exchanged: "授权完成",
    expired: "二维码已过期，请重新生成",
    failed: "授权失败，请检查账号并重新扫码",
  };
  return (
    <section>
      <form
        className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
        onSubmit={(e) => {
          e.preventDefault();
          void start();
        }}
      >
        {kind === "openapi" && <p className="mb-4 text-sm text-muted">
          {settings.data?.app_id ? `全局 App ID：${settings.data.app_id}` : settings.loading ? "正在读取全局 App ID…" : "请先在全局设置中配置 115 App ID。"}{" "}
          <a className="text-accent hover:underline" href="#/settings">前往全局设置</a>
        </p>}
        {settings.error && kind === "openapi" && <p role="alert" className="text-warn">{settings.error}</p>}
        {kind === "openapi" && (
          <Field>
            授权账号名称
            <Input
              required
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </Field>
        )}
        <Button loading={busy} disabled={kind === "openapi" && !settings.data?.app_id}>
          {kind === "events"
            ? "扫码授权事件同步"
            : account
              ? "重新授权"
              : "生成授权二维码"}
        </Button>
      </form>
      {session?.qr && (
        <canvas
          className="mx-auto my-4 block max-w-full"
          ref={canvas}
          aria-label={
            kind === "events" ? "115 事件授权二维码" : "115 授权二维码"
          }
        />
      )}{" "}
      {session && (
        <p className="my-2.5 wrap-anywhere text-muted" role="status">
          {labels[session.state] || session.state}
          {session.qr && ` · 剩余 ${remaining} 秒`}
        </p>
      )}
      {error && (
        <p className="my-2.5 wrap-anywhere text-muted" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
