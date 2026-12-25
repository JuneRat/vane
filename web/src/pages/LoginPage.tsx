import { formatError } from "../lib/format";
import { VaneMark } from "../components/ui/VaneMark";
import { PasswordInput, Field } from "../components/ui/FormControls";
import { useRef, useState } from "react";
import { MIN_PASSWORD_CHARS, loginMode, passwordSession, startSession, type BrowserSession } from "../api";
import { Button } from "../components/ui/Button";
import { ArrowRight, KeyRound, ShieldCheck } from "lucide-react";

export function LoginPage({
  onLogin,
  message,
}: {
  onLogin: (session: BrowserSession) => void;
  message: string;
}) {
  const setup = loginMode === "temporary", legacy = loginMode === "token";
  const [code, setCode] = useState(""), [repeat, setRepeat] = useState("");
  const [token, setToken] = useState(""),
    [error, setError] = useState(message),
    [busy, setBusy] = useState(false);
  const pending = useRef(false);
  return (
    <main className="relative grid min-h-screen place-items-center bg-canvas p-6">
      <div className="w-full max-w-[400px]">
        <div className="mb-6 flex items-center gap-2.5">
          <VaneMark />
          <span className="text-base font-semibold tracking-[-0.02em] text-ink">
            Vane
          </span>
          <span className="rounded-full border border-line bg-surface px-2 py-0.5 text-[11px] text-muted">
            Console
          </span>
        </div>

        <div className="rounded-2xl border border-line bg-surface p-6 shadow-panel md:p-7">
          <h1 className="text-xl font-semibold tracking-[-0.02em] text-ink">
            {setup ? "首次登录并修改密码" : "登录控制台"}
          </h1>
          <p className="mt-1 text-xs text-muted">
            {setup ? `输入容器首次启动时显示的临时密码，并设置至少 ${MIN_PASSWORD_CHARS} 个字符的新密码。` : legacy ? "输入管理员令牌以管理网盘、入库和播放。" : "使用管理密码登录 Vane。"}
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
                const trimmedCode = code.trim();
                if (setup && (token !== repeat || Array.from(token.trim()).length < MIN_PASSWORD_CHARS || trimmedCode === token)) {
                  setError(`密码至少 ${MIN_PASSWORD_CHARS} 个字符，两次输入须相同，并与临时密码不同`);
                  return;
                }
                const session = legacy ? await startSession(token) : await passwordSession(token, setup ? trimmedCode : undefined);
                setCode(""); setRepeat("");
                setToken("");
                onLogin(session);
              } catch (e) {
                setError(formatError(e));
              } finally {
                pending.current = false;
                setBusy(false);
              }
            }}
          >
            {setup && (
              <Field>
                <span>临时密码</span>
                <PasswordInput
                  required
                  autoFocus
                  autoComplete="off"
                  placeholder="粘贴首次启动时显示的临时密码"
                  value={code}
                  onChange={e => setCode(e.target.value)}
                  className="font-mono"
                />
              </Field>
            )}
            <Field>
              <span className="inline-flex items-center gap-1.5">
                <KeyRound size={12} className="text-muted" />
                {legacy ? "管理员令牌" : setup ? "新管理密码" : "管理密码"}
              </span>
              <PasswordInput
                autoComplete={legacy ? "off" : setup ? "new-password" : "current-password"}
                autoFocus={!setup}
                required
                placeholder={legacy ? "粘贴 VANE_ADMIN_TOKEN" : setup ? `设置至少 ${MIN_PASSWORD_CHARS} 位管理密码` : "输入管理密码"}
                value={token}
                onChange={(e) => setToken(e.target.value)}
                className="font-mono"
              />
            </Field>

            {setup && (
              <Field>
                <span>再次输入密码</span>
                <PasswordInput
                  required
                  autoComplete="new-password"
                  placeholder="再次输入以确认管理密码"
                  value={repeat}
                  onChange={e => setRepeat(e.target.value)}
                  className="font-mono"
                />
              </Field>
            )}
            {error && (
              <p
                role="alert"
                className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere"
              >
                {error}
              </p>
            )}

            <Button className="w-full" size="lg" loading={busy}>
              <span>{setup ? "保存并进入控制台" : "进入控制台"}</span>
              <ArrowRight size={14} />
            </Button>
          </form>

          <div className="mt-5 space-y-2 border-t border-line pt-4 text-[11px] leading-relaxed text-muted">
            <div className="flex items-start gap-2">
              <ShieldCheck size={14} className="mt-0.5 shrink-0 text-good" />
              <span>
                登录凭据不写入应用本地存储。会话最长 12 小时（空闲 2 小时到期），退出、重启或轮换令牌即失效。
              </span>
            </div>
            {!legacy && (
              <p className="wrap-anywhere">
                忘记密码或找不到临时密码？在 Compose 中设置 <code>VANE_ADMIN_PASSWORD</code> 并重建容器。登录后移除变量再重建，密码保持不变。
              </p>
            )}
          </div>
        </div>
      </div>
    </main>
  );
}
