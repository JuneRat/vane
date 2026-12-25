import { useState } from "react";
import { KeyRound } from "lucide-react";
import { MIN_PASSWORD_CHARS, changePassword, loginMode } from "../../api";
import { useConsole } from "../../lib/console";
import { formatError } from "../../lib/format";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { PasswordInput, FieldGrid, Field } from "../../components/ui/FormControls";
import { toast } from "../../components/ui/Toast";

export function PasswordSection() {
  const { session, updateSession } = useConsole();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  if (loginMode === "managed") {
    return (
      <Card title="管理密码由环境变量指定">
        <p className="text-xs text-secondary">移除 VANE_ADMIN_PASSWORD 并重建容器后，当前密码继续有效，届时可在此修改。</p>
      </Card>
    );
  }
  if (loginMode !== "password") {
    return (
      <Card
        title="控制台认证方式"
        description="当前实例运行在固定管理员令牌（VANE_ADMIN_TOKEN）模式，不启用本地密码文件。"
      >
        <p className="text-xs leading-relaxed text-secondary">
          如需轮换主管理员令牌，请更新环境变量或配置文件并重载服务；同时也可在下方签发按用途隔离的持久化 API 密钥供外部脚本、CLI 或监控采集使用。
        </p>
      </Card>
    );
  }

  return (
    <Card
      title="修改管理密码"
      description="修改后会立即吊销其他浏览器的活动会话，并自动为当前页面签发新会话。忘记密码时可设置 VANE_ADMIN_PASSWORD 并重建容器。"
    >
      <form
        className="space-y-4"
        onSubmit={async (e) => {
          e.preventDefault();
          if (busy) return;
          setError("");
          if (Array.from(next.trim()).length < MIN_PASSWORD_CHARS) {
            setError(`新密码至少需要 ${MIN_PASSWORD_CHARS} 个字符`);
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
            <PasswordInput
              required
              autoComplete="current-password"
              value={current}
              onChange={(e) => setCurrent(e.target.value)}
            />
          </Field>
          <Field>
            <span>新管理密码（至少 {MIN_PASSWORD_CHARS} 位）</span>
            <PasswordInput
              required
              minLength={MIN_PASSWORD_CHARS}
              autoComplete="new-password"
              value={next}
              onChange={(e) => setNext(e.target.value)}
            />
          </Field>
          <Field>
            <span>确认新密码</span>
            <PasswordInput
              required
              minLength={MIN_PASSWORD_CHARS}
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
