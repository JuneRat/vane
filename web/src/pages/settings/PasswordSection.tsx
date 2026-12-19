import { useState } from "react";
import { KeyRound } from "lucide-react";
import { changePassword, loginMode } from "../../api";
import { useConsole } from "../../lib/console";
import { formatError } from "../../lib/format";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Input, FieldGrid, Field } from "../../components/ui/FormControls";
import { toast } from "../../components/ui/Toast";

export function PasswordSection() {
  const { session, updateSession } = useConsole();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  if (loginMode !== "password") return null;

  return (
    <Card
      title="修改管理密码"
      description="修改后会立即吊销其他浏览器的活动会话，并自动为当前页面签发新会话。忘记密码时请在宿主机执行 vane reset-password。"
    >
      <form
        className="space-y-4"
        onSubmit={async (e) => {
          e.preventDefault();
          if (busy) return;
          setError("");
          if (next.trim().length < 12) {
            setError("新密码至少需要 12 个字符");
            return;
          }
          if (next !== confirm) {
            setError("两次输入的新密码须完全一致");
            return;
          }
          if (next === current) {
            setError("新密码不能与当前密码相同");
            return;
          }
          setBusy(true);
          try {
            const refreshed = await changePassword(session, current, next);
            updateSession(refreshed);
            setCurrent("");
            setNext("");
            setConfirm("");
            toast("管理密码已更新，其他设备会话已失效");
          } catch (err) {
            setError(formatError(err));
          } finally {
            setBusy(false);
          }
        }}
      >
        <FieldGrid cols={3}>
          <Field>
            <span>当前管理密码</span>
            <Input
              type="password"
              required
              autoComplete="current-password"
              value={current}
              onChange={(e) => setCurrent(e.target.value)}
            />
          </Field>
          <Field>
            <span>新管理密码（至少 12 位）</span>
            <Input
              type="password"
              required
              minLength={12}
              autoComplete="new-password"
              value={next}
              onChange={(e) => setNext(e.target.value)}
            />
          </Field>
          <Field>
            <span>确认新密码</span>
            <Input
              type="password"
              required
              minLength={12}
              autoComplete="new-password"
              value={confirm}
              onChange={(e) => setConfirm(e.target.value)}
            />
          </Field>
        </FieldGrid>

        {error && (
          <p
            role="alert"
            className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere"
          >
            {error}
          </p>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-xs text-muted wrap-anywhere">
            离线重置命令：
            <code className="font-mono text-ink">
              docker compose exec vane vane reset-password
            </code>
          </p>
          <Button loading={busy}>
            <KeyRound size={14} />
            更新管理密码
          </Button>
        </div>
      </form>
    </Card>
  );
}
