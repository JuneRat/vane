import { useCallback, useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { ApiError, base, type Account, type Action, type Call } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import type { Open115Settings } from "../../pages/SettingsPage";
import { Button, ButtonLink } from "../ui/Button";
import { Field, Input } from "../ui/FormControls";

type Session = {
  session_id: string; app_id: string; state: string; qrcode_content: string | null;
  expires_at: string; cookie_ready: boolean; openapi_ready: boolean; can_retry: boolean;
  error: string | null; error_code: string | null; account_id: string | null;
};
const terminal = ["authorized", "cancelled", "expired", "failed"];
const labels: Record<string, string> = {
  starting: "正在准备登录二维码", pending: "请用 115 手机端扫码并确认登录", scanned: "已扫码，请在手机确认",
  authorizing: "登录已完成，正在授权 OpenAPI", verifying: "正在核对两份凭据的账号身份", saving: "正在保存授权，请稍候",
  partial: "部分完成，尚未保存账号授权", authorized: "OpenAPI 与事件授权均已完成",
  cancelled: "已取消授权", expired: "会话已过期，请重新生成二维码", failed: "授权未完成，请重新生成二维码",
};

export function CombinedAuthFlow({ account, call, act, onCreated, onSaving }: {
  account?: Account; call: Call; act: Action; onCreated?: () => void; onSaving: (saving: boolean) => void;
}) {
  const settings = usePollingQuery<Open115Settings>(call, `${base}/settings/115`);
  const [name, setName] = useState(account?.name || ""), [session, setSession] = useState<Session | null>(null);
  const [busy, setBusy] = useState(false), [error, setError] = useState(""), [epoch, setEpoch] = useState(0);
  const running = useRef(false);
  const canvas = useRef<HTMLCanvasElement>(null), current = useRef<Session | null>(null), generation = useRef(0);
  const callbacks = useRef({ call, act, onCreated, onSaving });
  callbacks.current = { call, act, onCreated, onSaving };
  const path = (id: string) => `${base}/accounts/115/combined-auth/${id}`;
  const show = useCallback((next: Session) => { current.current = next; setSession(next); callbacks.current.onSaving(next.state === "saving"); }, []);
  useEffect(() => () => {
    ++generation.current;
    callbacks.current.onSaving(false);
    const s = current.current;
    if (s && !terminal.includes(s.state) && s.state !== "saving") void callbacks.current.call(path(s.session_id), "DELETE").catch(() => {});
  }, []);
  useEffect(() => {
    if (canvas.current && session?.qrcode_content) void QRCode.toCanvas(canvas.current, session.qrcode_content, { width: 220, margin: 2 })
      .then(() => canvas.current?.removeAttribute("style")).catch(() => setError("二维码绘制失败"));
  }, [session?.qrcode_content]);
  const id = session?.session_id;
  const expires = session?.expires_at;
  useEffect(() => {
    if (!expires) return;
    const timer = setTimeout(() => {
      const s = current.current, seq = generation.current;
      if (!s || terminal.includes(s.state)) return;
      // A COMMIT can outlive the deadline. Ask the server before calling it expired.
      void callbacks.current.call<Session>(path(s.session_id)).then((next) => {
        if (seq !== generation.current) return;
        show(next); setEpoch((n) => n + 1);
      }).catch((e) => {
        if (seq !== generation.current) return;
        if (e instanceof ApiError && e.status === 404) {
          ++generation.current;
          show({ ...s, state: "expired", qrcode_content: null, cookie_ready: false, openapi_ready: false, can_retry: false, error: null, error_code: null });
        } else setError(String(e));
      });
    }, Math.max(0, Date.parse(expires) - Date.now()));
    return () => clearTimeout(timer);
  }, [expires, show]);
  useEffect(() => {
    if (!id) return;
    const seq = generation.current;
    let active = true, timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const next = await call<Session>(path(id));
        if (!active || seq !== generation.current) return;
        show(next); setError("");
        if (next.state === "authorized") {
          void callbacks.current.act(async () => { callbacks.current.onCreated?.(); }, "OpenAPI 与事件授权已完成");
          return;
        }
        if (terminal.includes(next.state) || next.state === "partial") return;
      } catch (e) {
        if (!active || seq !== generation.current) return;
        setError(String(e));
        if (e instanceof ApiError && e.status < 500 && e.status !== 429) {
          const s = current.current;
          if (s) show({ ...s, state: e.status === 404 ? "expired" : "failed", qrcode_content: null, cookie_ready: false, openapi_ready: false, can_retry: false, error: null, error_code: null });
          return;
        }
      }
      if (active) timer = setTimeout(() => void poll(), 2000);
    };
    timer = setTimeout(() => void poll(), 500);
    return () => { active = false; clearTimeout(timer); };
  }, [id, epoch, call, show]);
  async function cancel() {
    if (!session || running.current) return;
    running.current = true;
    const seq = ++generation.current;
    setBusy(true); setError("");
    try { const next = await call<Session>(path(session.session_id), "DELETE"); if (seq === generation.current) { show(next); setEpoch((n) => n + 1); } }
    catch (e) { if (seq === generation.current) { setError(String(e)); setEpoch((n) => n + 1); } }
    finally { running.current = false; if (seq === generation.current) setBusy(false); }
  }
  async function start() {
    if (running.current) return;
    running.current = true;
    const seq = ++generation.current;
    setBusy(true); setError("");
    try {
      const previous = current.current;
      if (previous && !terminal.includes(previous.state)) await call(path(previous.session_id), "DELETE");
      const next = await call<Session>(`${base}/accounts/115/combined-auth`, "POST", { account_name: name, target_account_id: account?.id });
      if (seq !== generation.current) { await call(path(next.session_id), "DELETE"); return; }
      show(next); setEpoch((n) => n + 1);
    } catch (e) { if (seq === generation.current) setError(String(e)); }
    finally { running.current = false; if (seq === generation.current) setBusy(false); }
  }
  async function retry() {
    if (!session || running.current) return;
    running.current = true;
    setBusy(true); setError("");
    const seq = generation.current;
    try { const next = await call<Session>(`${path(session.session_id)}/retry`, "POST"); if (seq === generation.current) { show(next); setEpoch((n) => n + 1); } }
    catch (e) { if (seq === generation.current) setError(String(e)); }
    finally { running.current = false; if (seq === generation.current) setBusy(false); }
  }
  const saving = session?.state === "saving";
  const invalidAppId = session?.error_code === "app_id_invalid";
  return <section className="space-y-4">
    <p className="text-sm text-muted">手机只需扫码一次，同时授权日常同步、播放与事件同步。事件 Cookie 过期后，OpenAPI 仍按自身授权状态运行。</p>
    <p className="text-sm text-muted">{settings.data?.app_id ? `全局 App ID：${settings.data.app_id}` : settings.loading ? "正在读取全局 App ID…" : "请先在全局设置中配置 115 App ID。"} <a className="text-accent hover:underline" href="#/settings">前往全局设置</a></p>
    <form className="space-y-3" onSubmit={(e) => { e.preventDefault(); void start(); }}>
      <Field>授权账号名称<Input required value={name} maxLength={255} disabled={busy || saving} onChange={(e) => setName(e.target.value)} /></Field>
      <Button loading={busy} disabled={saving || !settings.data?.app_id}>{session ? "重新生成二维码" : "生成授权二维码"}</Button>
    </form>
    {session?.qrcode_content && <><canvas ref={canvas} className="mx-auto block max-w-full" aria-label="115 一次扫码授权二维码" /><p className="text-center text-xs text-muted">请在 4 分钟内完成手机扫码确认。</p></>}
    {session && <div className="space-y-2">
      <p role="status">{labels[session.state] || "正在授权"}</p>
      <p className="text-xs text-muted">本次 App ID：{session.app_id} · 会话到期：{new Date(session.expires_at).toLocaleTimeString("zh-CN", { hour12: false })}</p>
      <ul className="space-y-1 text-sm text-muted">
        <li>事件登录：{session.cookie_ready ? "已取得" : "待完成"}</li>
        <li>OpenAPI：{session.openapi_ready ? "已验证" : "待完成"}</li>
      </ul>
      {session.state === "partial" && !invalidAppId && <p className="text-sm text-warn">{session.openapi_ready ? "两份凭据已验证，重试仅重新保存。" : "已取得事件登录，OpenAPI 尚未完成。重试不需要再次手机扫码。"} 临时凭据在取消、会话到期或服务重启后清除。</p>}
      <div className="flex flex-wrap gap-2">
        {invalidAppId && <ButtonLink href="#/settings">修改 App ID</ButtonLink>}
        {session.can_retry && !invalidAppId && <Button type="button" loading={busy} onClick={() => void retry()}>{session.openapi_ready ? "重试保存" : "重试 OpenAPI 授权"}</Button>}
        {!terminal.includes(session.state) && <Button type="button" variant="ghost" disabled={busy || saving} onClick={() => void cancel()}>取消本次授权</Button>}
      </div>
    </div>}
    {(error || session?.error || settings.error) && <p role="alert" className="text-sm text-warn">{error || session?.error || settings.error}</p>}
  </section>;
}
