import { Input, Field } from "../components/ui/FormControls";
import { useRef, useState } from "react";
import { startSession, type BrowserSession } from "../api";
import { Button } from "../components/ui/Button";
import { ArrowRight, KeyRound, ShieldCheck } from "lucide-react";

export function LoginPage({
  onLogin,
  message,
}: {
  onLogin: (session: BrowserSession) => void;
  message: string;
}) {
  const [token, setToken] = useState(""),
    [error, setError] = useState(message),
    [busy, setBusy] = useState(false);
  const pending = useRef(false);
  return (
    <main className="relative grid min-h-screen place-items-center bg-canvas p-6">
      <div className="w-full max-w-[400px]">
        <div className="mb-6 flex items-center gap-2.5">
          <div className="flex size-8 items-center justify-center rounded-lg bg-primary-bg text-sm font-bold text-primary-fg">
            V
          </div>
          <span className="text-base font-semibold tracking-[-0.02em] text-ink">
            Vane
          </span>
          <span className="rounded-full border border-line bg-surface px-2 py-0.5 text-[11px] text-muted">
            Console
          </span>
        </div>

        <div className="rounded-2xl border border-line bg-surface p-6 shadow-panel md:p-7">
          <h1 className="text-xl font-semibold tracking-[-0.02em] text-ink">
            登录控制面
          </h1>
          <p className="mt-1 text-xs text-muted">
            输入管理员令牌以建立可撤销的浏览器会话。
          </p>

          <form
            className="mt-6 space-y-4"
            onSubmit={async (e) => {
              e.preventDefault();
              if (pending.current) return;
              pending.current = true;
              setBusy(true);
              setError("");
              try {
                const session = await startSession(token);
                setToken("");
                onLogin(session);
              } catch (e) {
                setError(String(e));
              } finally {
                pending.current = false;
                setBusy(false);
              }
            }}
          >
            <Field>
              <span className="inline-flex items-center gap-1.5">
                <KeyRound size={12} className="text-muted" />
                管理员令牌
              </span>
              <Input
                type="password"
                autoComplete="off"
                autoFocus
                required
                placeholder="粘贴 VANE_ADMIN_TOKEN"
                value={token}
                onChange={(e) => setToken(e.target.value)}
                className="h-9 font-mono"
              />
            </Field>

            {error && (
              <p
                role="alert"
                className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere"
              >
                {error}
              </p>
            )}

            <Button className="w-full" size="lg" loading={busy}>
              <span>进入控制台</span>
              <ArrowRight size={14} />
            </Button>
          </form>

          <div className="mt-5 flex items-start gap-2 border-t border-line pt-4 text-[11px] leading-relaxed text-muted">
            <ShieldCheck size={14} className="mt-0.5 shrink-0 text-good" />
            <span>
              令牌不写入浏览器存储；会话最长 12 小时（空闲 2 小时到期），退出、重启或轮换令牌即失效。
            </span>
          </div>
        </div>
      </div>
    </main>
  );
}
