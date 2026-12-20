import { useState } from "react";
import { Copy, KeyRound, Plus, Trash2 } from "lucide-react";
import { useConsole, usePageAction } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { date } from "../../lib/format";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import { Input, Field } from "../../components/ui/FormControls";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { toast } from "../../components/ui/Toast";

type ApiKeyScope = "offline_download" | "metrics" | "admin";

type ApiKeyItem = {
  id: string;
  name: string;
  scopes: ApiKeyScope[];
  enabled: boolean;
  created_at: string;
  revoked_at: string | null;
};

type ApiKeyCreated = ApiKeyItem & { token: string };

const scopeMeta: Record<ApiKeyScope, { label: string; description: string }> = {
  offline_download: {
    label: "云下载",
    description: "供油猴脚本或外部下载器提交磁力/ed2k 链接与查看任务状态",
  },
  metrics: {
    label: "监控指标",
    description: "仅允许拉取 Prometheus /metrics 与 /healthz 健康状态",
  },
  admin: {
    label: "管理 CLI",
    description: "供 vane admin CLI 与运维脚本调用（不可修改密码或管理 API 密钥）",
  },
};

const allScopes: ApiKeyScope[] = ["offline_download", "metrics", "admin"];

async function copyText(text: string, label: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`已复制${label}`);
  } catch {
    toast("浏览器限制复制，请手动选中复制。", true);
  }
}

export function ApiKeysSection() {
  const { call } = useConsole();
  const query = usePollingQuery<ApiKeyItem[]>(call, "/api/v1/api-keys");
  const { act } = usePageAction(query.reload);

  const [name, setName] = useState("");
  const [scopes, setScopes] = useState<ApiKeyScope[]>(["offline_download"]);
  const [busy, setBusy] = useState(false);
  const [issued, setIssued] = useState<ApiKeyCreated | null>(null);

  const toggleScope = (scope: ApiKeyScope) =>
    setScopes((prev) =>
      prev.includes(scope) ? prev.filter((s) => s !== scope) : [...prev, scope],
    );

  const keys = query.data || [];

  return (
    <Card
      title="分域 API 密钥"
      description="在密码登录或令牌模式下，为油猴云下载脚本、Prometheus 监控或 vane admin CLI 签发按用途隔离的持久化 Bearer 密钥，可随时单独吊销。"
    >
      <div className="space-y-4">
        {issued && (
          <div
            role="status"
            className="space-y-2.5 rounded-xl border border-accent-line bg-accent-soft/60 p-4 text-xs"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <strong className="text-ink wrap-anywhere">
                新密钥「{issued.name}」已签发（仅显示一次，请立即保存）
              </strong>
              <Button size="sm" variant="ghost" onClick={() => setIssued(null)}>
                我已保存，关闭提示
              </Button>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <code className="min-w-0 flex-1 select-all rounded border border-line bg-surface px-2.5 py-1.5 font-mono text-ink wrap-anywhere">
                {issued.token}
              </code>
              <Button
                size="sm"
                variant="secondary"
                onClick={() => void copyText(issued.token, "API 密钥")}
              >
                <Copy size={13} />
                复制密钥
              </Button>
            </div>
            {issued.scopes.includes("admin") && (
              <div className="flex flex-wrap items-center justify-between gap-2">
                <code className="min-w-0 flex-1 select-all rounded border border-line bg-surface px-2.5 py-1.5 font-mono text-[11px] text-secondary wrap-anywhere">
                  {`export VANE_ADMIN_TOKEN=${issued.token}`}
                </code>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    void copyText(`export VANE_ADMIN_TOKEN=${issued.token}`, "CLI 环境变量")
                  }
                >
                  <Copy size={13} />
                  复制 CLI 变量
                </Button>
              </div>
            )}
          </div>
        )}

        <form
          className="space-y-3 rounded-xl border border-line bg-subtle/30 p-3.5"
          onSubmit={async (e) => {
            e.preventDefault();
            const trimmed = name.trim();
            if (!trimmed || !scopes.length || busy) return;
            setBusy(true);
            void act(async () => {
              try {
                const created = await call<ApiKeyCreated>("/api/v1/api-keys", "POST", {
                  name: trimmed,
                  scopes,
                });
                setIssued(created);
                setName("");
              } finally {
                setBusy(false);
              }
            }, "API 密钥已签发");
          }}
        >
          <div className="flex flex-wrap items-end gap-3">
            <Field className="min-w-[200px] flex-1">
              <span>密钥用途名称</span>
              <Input
                required
                maxLength={80}
                placeholder="例如：浏览器油猴脚本 / Prometheus / 宿主机 CLI"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </Field>
            <Button loading={busy} disabled={!name.trim() || !scopes.length}>
              <Plus size={14} />
              签发密钥
            </Button>
          </div>
          <fieldset className="space-y-2">
            <legend className="text-xs font-medium text-secondary">
              选择授权范围（最小权限原则，可多选）
            </legend>
            <div className="grid grid-cols-1 gap-2 md:grid-cols-3">
              {allScopes.map((scope) => {
                const checked = scopes.includes(scope);
                return (
                  <label
                    key={scope}
                    className={`flex cursor-pointer items-start gap-2 rounded-lg border p-2.5 text-xs transition-colors ${
                      checked
                        ? "border-accent-line bg-accent-soft/40"
                        : "border-line bg-surface hover:border-line-strong"
                    }`}
                  >
                    <Input
                      type="checkbox"
                      className="mt-0.5"
                      checked={checked}
                      onChange={() => toggleScope(scope)}
                    />
                    <span className="min-w-0">
                      <span className="block font-medium text-ink">{scopeMeta[scope].label}</span>
                      <span className="mt-0.5 block text-[11px] leading-relaxed text-muted">
                        {scopeMeta[scope].description}
                      </span>
                    </span>
                  </label>
                );
              })}
            </div>
          </fieldset>
        </form>

        {query.error && (
          <p role="alert" className="text-xs text-warn wrap-anywhere">
            无法读取 API 密钥列表：{query.error}
          </p>
        )}

        {keys.length > 0 ? (
          <div className="divide-y divide-line rounded-xl border border-line">
            {keys.map((item) => (
              <div
                key={item.id}
                className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-xs"
              >
                <div className="min-w-0 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <KeyRound size={13} className="shrink-0 text-muted" />
                    <span className="font-medium text-ink wrap-anywhere">{item.name}</span>
                    <Badge tone={item.enabled ? "good" : "neutral"} dot>
                      {item.enabled ? "生效中" : "已吊销"}
                    </Badge>
                    {item.scopes.map((s) => (
                      <Badge key={s} tone="accent">
                        {scopeMeta[s]?.label ?? s}
                      </Badge>
                    ))}
                  </div>
                  <p className="font-mono text-[11px] text-muted">
                    创建于 {date(item.created_at)}
                    {item.revoked_at ? ` · 吊销于 ${date(item.revoked_at)}` : ""}
                  </p>
                </div>
                {item.enabled && (
                  <Button
                    size="sm"
                    variant="danger"
                    onClick={async () => {
                      if (
                        !(await confirmAction(
                          `确认吊销 API 密钥「${item.name}」？使用该密钥的脚本、监控或 CLI 将立即收到 401。`,
                        ))
                      )
                        return;
                      void act(
                        () => call(`/api/v1/api-keys/${item.id}`, "DELETE"),
                        "API 密钥已吊销",
                      );
                    }}
                  >
                    <Trash2 size={13} />
                    吊销
                  </Button>
                )}
              </div>
            ))}
          </div>
        ) : query.data ? (
          <p className="text-xs text-muted">尚未签发任何分域 API 密钥。</p>
        ) : null}
      </div>
    </Card>
  );
}
