import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { useState } from "react";
import { Copy, KeyRound, Trash2 } from "lucide-react";
import type { WebhookClient, WebhookClientCreated } from "../../api";
import { useConsole, usePageAction } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Card } from "../ui/Card";
import { Button } from "../ui/Button";
import { Badge } from "../ui/Badge";
import { Input, Field } from "../ui/FormControls";
import { confirmAction } from "../ui/ConfirmDialog";
import { toast } from "../ui/Toast";

async function copyText(text: string, label: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`已复制${label}`);
  } catch {
    toast("浏览器限制复制，请手动选中复制。", true);
  }
}

export function WebhookClients({
  taskId,
  taskName,
}: {
  taskId: string;
  taskName?: string;
}) {
  const { call } = useConsole();
  const query = usePollingQuery<WebhookClient[]>(
    call,
    taskId ? `/api/v1/sync-tasks/${taskId}/webhook-clients` : null,
  );
  const { act } = usePageAction(query.reload);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [issued, setIssued] = useState<{ name: string; token: string } | null>(null);

  useUnsavedChanges(!!issued || busy || !!name.trim());
  const clients = query.data || [];

  return (
    <Card
      title={taskName ? `定点入库 Webhook 凭据 · ${taskName}` : "定点入库 Webhook 凭据"}
      description="为上游下载器或自动化脚本签发任务专用 Bearer 凭据，仅可向当前同步目录提交入库请求。"
    >
      <div className="space-y-4">
        {issued && (
          <div
            role="status"
            className="space-y-2 rounded-xl border border-accent-line bg-accent-soft/60 p-4 text-xs"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <strong className="text-ink wrap-anywhere">
                新凭据「{issued.name}」已签发（仅显示一次，请立即保存）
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
                onClick={() => void copyText(issued.token, "Webhook 凭据")}
              >
                <Copy size={13} />
                复制令牌
              </Button>
            </div>
            <details className="text-secondary">
              <summary className="cursor-pointer">查看调用示例（标准幂等 / 免脚本兼容）</summary>
              <div className="mt-2 space-y-2.5">
                <div>
                  <p className="mb-1 text-[11px] font-medium text-ink">
                    1. 生态兼容接口（推荐 MoviePilot / 下载器直接回调，无需 Idempotency-Key，自动合并未开始排队请求并支持同季多集连发、忽略多余字段）：
                  </p>
                  <pre className="overflow-x-auto rounded border border-line bg-surface p-2.5 font-mono text-[11px] text-ink">
{`curl -X POST "${location.origin}/api/v1/library/webhook" \\
  -H "Authorization: Bearer ${issued.token}" \\
  -H "Content-Type: application/json" \\
  -d '{"path": "Shows/Series/Season 1"}'`}
                  </pre>
                </div>
                <div>
                  <p className="mb-1 text-[11px] font-medium text-ink">
                    2. 严格幂等接口（适用于自研脚本或 deploy/trigger_path.py）：
                  </p>
                  <pre className="overflow-x-auto rounded border border-line bg-surface p-2.5 font-mono text-[11px] text-ink">
{`curl -X POST "${location.origin}/api/v1/library/requests" \\
  -H "Authorization: Bearer ${issued.token}" \\
  -H "Idempotency-Key: <上游唯一事件键>" \\
  -H "Content-Type: application/json" \\
  -d '{"path": "/Movies/2026"}'`}
                  </pre>
                </div>
              </div>
            </details>
          </div>
        )}

        <form
          className="flex flex-wrap items-end gap-3"
          onSubmit={async (e) => {
            e.preventDefault();
            const trimmed = name.trim();
            if (!trimmed || busy || issued) return;
            setBusy(true);
            void act(async () => {
              try {
                const created = await call<WebhookClientCreated>(
                  `/api/v1/sync-tasks/${taskId}/webhook-clients`,
                  "POST",
                  { name: trimmed },
                );
                setIssued({ name: trimmed, token: created.token });
                setName("");
              } finally {
                setBusy(false);
              }
            }, "Webhook 凭据已签发");
          }}
        >
          <Field className="min-w-[200px] flex-1">
            <span>凭据名称</span>
            <Input
              required
              maxLength={80}
              placeholder="例如：MoviePilot / qBittorrent 脚本"
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </Field>
          <Button loading={busy} disabled={!!issued}>
            <KeyRound size={14} />
            签发凭据
          </Button>
        </form>

        {query.error && (
          <p role="alert" className="text-xs text-warn wrap-anywhere">
            无法读取凭据列表：{query.error}
          </p>
        )}

        {clients.length > 0 ? (
          <div className="divide-y divide-line rounded-xl border border-line">
            {clients.map((c) => (
              <div
                key={c.id}
                className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-xs"
              >
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <span className="font-medium text-ink wrap-anywhere">{c.name}</span>
                  <Badge tone={c.enabled ? "good" : "neutral"} dot>
                    {c.enabled ? "生效中" : "已吊销"}
                  </Badge>
                  <code className="font-mono text-[11px] text-muted wrap-anywhere">
                    {c.id}
                  </code>
                </div>
                {c.enabled && (
                  <Button
                    size="sm"
                    variant="danger"
                    onClick={async () => {
                      if (
                        !(await confirmAction(
                          `确认吊销凭据「${c.name}」？使用该令牌的上游脚本将立即收到 401。`,
                        ))
                      )
                        return;
                      void act(
                        () => call(`/api/v1/webhook-clients/${c.id}`, "DELETE"),
                        "凭据已吊销",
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
          <p className="text-xs text-muted">
            当前同步目录还没有签发 Webhook 凭据。
          </p>
        ) : null}
      </div>
    </Card>
  );
}
