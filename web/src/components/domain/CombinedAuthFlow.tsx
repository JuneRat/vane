import { visibleTimeout } from "./visibleTimeout";
import { formatError } from "../../lib/format";
import { useCallback, useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { ApiError, base, type Account, type Action, type Call } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Open115AppIdInline, type Open115Settings } from "./Open115AppIdInline";
import { Button } from "../ui/Button";
import { Badge } from "../ui/Badge";
import { Field, Input } from "../ui/FormControls";
import { CheckCircle2, CircleDashed, QrCode, RefreshCw } from "lucide-react";

type Session = {
  session_id: string;
  app_id: string;
  state: string;
  qrcode_content: string | null;
  expires_at: string;
  cookie_ready: boolean;
  openapi_ready: boolean;
  can_retry: boolean;
  error: string | null;
  error_code: string | null;
  account_id: string | null;
};

const terminal = ["authorized", "cancelled", "expired", "failed"];
const labels: Record<string, string> = {
  starting: "正在准备登录二维码…",
  pending: "请使用 115 手机端扫码并确认",
  scanned: "已扫码，请在手机端点击确认",
  authorizing: "登录已确认，正在授权基础功能…",
  verifying: "正在核对两份凭据的 115 账号身份…",
  saving: "正在安全保存加密凭据，请稍候…",
  partial: "部分完成，尚未保存账号授权",
  authorized: "基础功能与事件同步授权均已完成",
  cancelled: "已取消本次授权",
  expired: "二维码会话已过期，请重新生成",
  failed: "授权未完成，请重新生成二维码",
};

export function CombinedAuthFlow({
  account,
  call,
  act,
  onCreated,
  onSaving,
  name, onNameChange, onActiveChange, onBasic,
  onNavigateSettings,
}: {
  account?: Account;
  call: Call;
  act: Action;
  onCreated?: (createdId?: string) => void;
  name: string;
  onNameChange: (name: string) => void;
  onActiveChange: (active: boolean) => void;
  onBasic: () => void;
  onSaving: (saving: boolean) => void;
  onNavigateSettings?: () => void;
}) {
  const settings = usePollingQuery<Open115Settings>(call, `${base}/settings/115`);
  const [session, setSession] = useState<Session | null>(null);
  const [busy, setBusy] = useState(false),
    [error, setError] = useState(""),
    [epoch, setEpoch] = useState(0);
  const running = useRef(false);
  const canvas = useRef<HTMLCanvasElement>(null),
    current = useRef<Session | null>(null),
    generation = useRef(0);
  const callbacks = useRef({ call, act, onCreated, onSaving });
  callbacks.current = { call, act, onCreated, onSaving };
  const path = (id: string) => `${base}/accounts/115/combined-auth/${id}`;
  const show = useCallback((next: Session) => {
    current.current = next;
    setSession(next);
    callbacks.current.onSaving(next.state === "saving");
  }, []);

  useEffect(
    () => () => {
      ++generation.current;
      callbacks.current.onSaving(false);
      const s = current.current;
      if (s && !terminal.includes(s.state) && s.state !== "saving")
        void callbacks.current.call(path(s.session_id), "DELETE").catch(() => {});
    },
    [],
  );

  useEffect(() => {
    if (canvas.current && session?.qrcode_content)
      void QRCode.toCanvas(canvas.current, session.qrcode_content, {
        width: 210,
        margin: 2,
      })
        .then(() => canvas.current?.removeAttribute("style"))
        .catch(() => setError("二维码绘制失败"));
  }, [session?.qrcode_content]);

  const id = session?.session_id;
  // Pending sessions already check their state in poll. Partial sessions stop polling.
  const expires = session?.state === "partial" ? session.expires_at : undefined;
  useEffect(() => {
    if (!expires) return;
    return visibleTimeout(() => {
      const s = current.current,
        seq = generation.current;
      if (!s || terminal.includes(s.state)) return;
      void callbacks.current
        .call<Session>(path(s.session_id))
        .then((next) => {
          if (seq !== generation.current) return;
          show(next);
          setEpoch((n) => n + 1);
        })
        .catch((e) => {
          if (seq !== generation.current) return;
          if (e instanceof ApiError && e.status === 404) {
            ++generation.current;
            show({
              ...s,
              state: "expired",
              qrcode_content: null,
              cookie_ready: false,
              openapi_ready: false,
              can_retry: false,
              error: null,
              error_code: null,
            });
          } else setError(formatError(e));
        });
    }, Math.max(0, Date.parse(expires) - Date.now()));
  }, [expires, show]);

  useEffect(() => {
    if (!id) return;
    const seq = generation.current;
    let active = true,
      cancelTimer: () => void;
    const poll = async () => {
      try {
        const next = await call<Session>(path(id));
        if (!active || seq !== generation.current) return;
        show(next);
        setError("");
        if (next.state === "authorized") {
          void callbacks.current.act(async () => {
            callbacks.current.onCreated?.(next.account_id ?? undefined);
          }, "基础功能与事件授权已完成");
          return;
        }
        if (terminal.includes(next.state) || next.state === "partial") return;
      } catch (e) {
        if (!active || seq !== generation.current) return;
        setError(formatError(e));
        if (e instanceof ApiError && e.status < 500 && e.status !== 429) {
          const s = current.current;
          if (s)
            show({
              ...s,
              state: e.status === 404 ? "expired" : "failed",
              qrcode_content: null,
              cookie_ready: false,
              openapi_ready: false,
              can_retry: false,
              error: null,
              error_code: null,
            });
          return;
        }
      }
      if (active) cancelTimer = visibleTimeout(() => void poll(), 2000);
    };
    cancelTimer = visibleTimeout(() => void poll(), 500);
    return () => {
      active = false;
      cancelTimer();
    };
  }, [id, epoch, call, show]);

  async function cancel(useBasic = false) {
    if (!session || running.current) return;
    running.current = true;
    const seq = ++generation.current;
    setBusy(true);
    setError("");
    try {
      const next = await call<Session>(path(session.session_id), "DELETE");
      if (seq === generation.current) {
        show(next);
        if (useBasic && next.state === "cancelled") onBasic();
        setEpoch((n) => n + 1);
      }
    } catch (e) {
      if (seq === generation.current) {
        setError(formatError(e));
        setEpoch((n) => n + 1);
      }
    } finally {
      running.current = false;
      if (seq === generation.current) setBusy(false);
    }
  }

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
    if (running.current) return;
    running.current = true;
    const seq = ++generation.current;
    setBusy(true);
    setError("");
    try {
      const previous = current.current;
      if (previous && !terminal.includes(previous.state))
        await call(path(previous.session_id), "DELETE");
      const next = await call<Session>(`${base}/accounts/115/combined-auth`, "POST", {
        account_name: name,
        target_account_id: account?.id,
      });
      if (seq !== generation.current) {
        await call(path(next.session_id), "DELETE");
        return;
      }
      show(next);
      setEpoch((n) => n + 1);
    } catch (e) {
      if (seq === generation.current) setError(formatError(e));
    } finally {
      running.current = false;
      if (seq === generation.current) setBusy(false);
    }
  }

  async function retry() {
    if (!session || running.current) return;
    running.current = true;
    setBusy(true);
    setError("");
    const seq = generation.current;
    try {
      const next = await call<Session>(`${path(session.session_id)}/retry`, "POST");
      if (seq === generation.current) {
        show(next);
        setEpoch((n) => n + 1);
      }
    } catch (e) {
      if (seq === generation.current) setError(formatError(e));
    } finally {
      running.current = false;
      if (seq === generation.current) setBusy(false);
    }
  }

  const active = busy || (!!session && !terminal.includes(session.state));
  useEffect(() => {
    onActiveChange(active);
    return () => onActiveChange(false);
  }, [active, onActiveChange]);
  const saving = session?.state === "saving";
  const invalidAppId = session?.error_code === "app_id_invalid";

  return (
    <section className="space-y-4">
      {settings.loading && !settings.data ? (
        <p className="text-xs text-muted">正在读取 115 驱动 App ID 配置…</p>
      ) : (
        <Open115AppIdInline
          key={invalidAppId ? session.session_id : "configured"}
          value={settings.data}
          call={call}
          mode="auth-guard"
          defaultOpen={invalidAppId}
          onNavigateSettings={onNavigateSettings}
          onSaved={async () => {
            await settings.reload();
          }}
        />
      )}

      <form
        className="flex flex-wrap items-end gap-2.5 sm:flex-nowrap"
        onSubmit={(e) => {
          e.preventDefault();
          void start();
        }}
      >
        <Field className="w-full flex-1">
          <span>账号名称</span>
          <Input
            required
            value={name}
            maxLength={255}
            disabled={active}
            placeholder="例如：主 115 网盘"
            onChange={(e) => onNameChange(e.target.value)}
          />
        </Field>
        <Button loading={busy} disabled={saving || !settings.data?.app_id}>
          {session ? <RefreshCw size={14} /> : <QrCode size={14} />}
          {session ? "重新生成二维码" : "生成授权二维码"}
        </Button>
      </form>

      {session?.qrcode_content && (
        <div className="flex flex-col items-center rounded-xl border border-line bg-subtle/40 p-5">
          <div className="rounded-xl bg-white p-2.5 shadow-sm">
            <canvas
              ref={canvas}
              className="block max-w-full"
              aria-label="115 一次扫码授权二维码"
            />
          </div>
          <p className="mt-3 text-xs text-muted">请在 4 分钟内用 115 App 扫码并确认</p>
        </div>
      )}

      {session && (
        <div className="space-y-3 rounded-xl border border-line bg-subtle/30 p-3.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p role="status" className="text-[13px] font-medium text-ink">
              {labels[session.state] || "正在授权"}
            </p>
            <span className="font-mono text-[11px] text-muted">
              App ID {session.app_id} · 到期{" "}
              {new Date(session.expires_at).toLocaleTimeString("zh-CN", { hour12: false })}
            </span>
          </div>

          <div className="flex flex-wrap gap-2">
            <Badge tone={session.cookie_ready ? "good" : "neutral"}>
              {session.cookie_ready ? <CheckCircle2 size={12} /> : <CircleDashed size={12} />}
              事件登录：{session.cookie_ready ? "已取得" : "待完成"}
            </Badge>
            <Badge tone={session.openapi_ready ? "good" : "neutral"}>
              {session.openapi_ready ? <CheckCircle2 size={12} /> : <CircleDashed size={12} />}
              基础授权：{session.openapi_ready ? "已验证" : "待完成"}
            </Badge>
          </div>

          {session.state === "partial" && !invalidAppId && (
            <p className="text-xs leading-relaxed text-warn">
              {session.openapi_ready
                ? "两份凭据已验证，点击重试仅重新保存。"
                : "已取得事件登录，基础授权尚未完成，点击重试无需再次手机扫码。"}
            </p>
          )}

          <div className="flex flex-wrap gap-2">
            {session.can_retry && !invalidAppId && (
              <Button type="button" size="sm" loading={busy} onClick={() => void retry()}>
                {session.openapi_ready ? "重试保存" : "重试基础授权"}
              </Button>
            )}
            {!terminal.includes(session.state) && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={busy || saving}
                onClick={() => void cancel()}
              >
                取消本次授权
              </Button>
            )}
          </div>
        </div>
      )}

      {!busy && !invalidAppId && (session?.state === "pending" || session?.state === "partial" || session?.state === "failed" || (!session && error)) && (
        <Button type="button" variant="secondary" onClick={() => {
          if (session?.state === "partial" || session?.state === "pending") void cancel(true);
          else onBasic();
        }}>改为仅授权基础功能</Button>
      )}
      {(error || session?.error || settings.error) && (
        <p
          role="alert"
          className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere"
        >
          {error || session?.error || settings.error}
        </p>
      )}
    </section>
  );
}
