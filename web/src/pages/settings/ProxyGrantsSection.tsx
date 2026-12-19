import { useState } from "react";
import { Copy, Plus, RefreshCw, Shield } from "lucide-react";
import type { ProxyGrant, ProxyGrantToken, Server } from "../../api";
import { useConsole, usePageAction } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import { Input, Field, Switch } from "../../components/ui/FormControls";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { toast } from "../../components/ui/Toast";

async function copyText(text: string, label: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`已复制${label}`);
  } catch {
    toast("浏览器限制复制，请手动选中复制。", true);
  }
}

export function ProxyGrantsSection() {
  const { call } = useConsole();
  const grants = usePollingQuery<ProxyGrant[]>(call, "/api/v1/proxy-grants");
  const servers = usePollingQuery<Server[]>(call, "/api/v1/media-servers");
  const { act } = usePageAction(grants.reload);

  const [nodeId, setNodeId] = useState("");
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  const [creating, setCreating] = useState(false);
  const [issued, setIssued] = useState<ProxyGrantToken | null>(null);
  const [editing, setEditing] = useState<string | null>(null);

  const serverList = servers.data || [];
  const serverName = (id: string) =>
    serverList.find((s) => s.id === id)?.name || id;

  const toggleCreateServer = (id: string) =>
    setSelectedServers((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );

  return (
    <Card
      title="独立代理节点授权"
      description="为拆分部署的 vane proxy 节点签发受限边车凭据、控制授权媒体服务器范围或在线轮换令牌。单体部署无需配置。"
    >
      <div className="space-y-4">
        {issued && (
          <div
            role="status"
            className="space-y-2 rounded-xl border border-accent-line bg-accent-soft/60 p-4 text-xs"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <strong className="text-ink wrap-anywhere">
                代理节点「{issued.node_id}」凭据（第 {issued.generation} 代 · 仅显示一次）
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
                onClick={() => void copyText(issued.token, "代理令牌")}
              >
                <Copy size={13} />
                复制令牌
              </Button>
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <code className="min-w-0 flex-1 select-all rounded border border-line bg-surface px-2.5 py-1.5 font-mono text-[11px] text-secondary wrap-anywhere">
                {`VANE_NODE_ID=${issued.node_id} VANE_SIDECAR_TOKEN=${issued.token}`}
              </code>
              <Button
                size="sm"
                variant="ghost"
                onClick={() =>
                  void copyText(
                    `VANE_NODE_ID=${issued.node_id}\nVANE_SIDECAR_TOKEN=${issued.token}\n`,
                    "环境变量片段",
                  )
                }
              >
                <Copy size={13} />
                复制 env
              </Button>
            </div>
          </div>
        )}

        <form
          className="space-y-3 rounded-xl border border-line bg-subtle/40 p-3.5"
          onSubmit={async (e) => {
            e.preventDefault();
            const trimmed = nodeId.trim();
            if (!trimmed || creating) return;
            setCreating(true);
            void act(async () => {
              try {
                const res = await call<ProxyGrantToken>(
                  "/api/v1/proxy-grants",
                  "POST",
                  { node_id: trimmed, server_ids: selectedServers },
                );
                setIssued(res);
                setNodeId("");
                setSelectedServers([]);
              } finally {
                setCreating(false);
              }
            }, "代理节点授权已创建");
          }}
        >
          <div className="flex flex-wrap items-end gap-3">
            <Field className="min-w-[200px] flex-1">
              <span>新代理节点 ID</span>
              <Input
                required
                maxLength={64}
                pattern="[A-Za-z0-9._-]{1,64}"
                className="font-mono"
                placeholder="例如：edge-hk-1（字母、数字、._-）"
                value={nodeId}
                onChange={(e) => setNodeId(e.target.value)}
              />
            </Field>
            <Button loading={creating}>
              <Plus size={14} />
              创建节点授权
            </Button>
          </div>
          {serverList.length > 0 && (
            <fieldset className="space-y-1.5">
              <legend className="text-xs font-medium text-secondary">
                授权可路由的媒体服务器（可留空，稍后调整）
              </legend>
              <div className="flex flex-wrap gap-3 text-xs">
                {serverList.map((s) => (
                  <label
                    key={s.id}
                    className="inline-flex cursor-pointer items-center gap-1.5 text-ink"
                  >
                    <input
                      type="checkbox"
                      checked={selectedServers.includes(s.id)}
                      onChange={() => toggleCreateServer(s.id)}
                    />
                    <span className="wrap-anywhere">{s.name}</span>
                  </label>
                ))}
              </div>
            </fieldset>
          )}
        </form>

        {grants.error && (
          <p role="alert" className="text-xs text-warn wrap-anywhere">
            无法读取代理授权列表：{grants.error}
          </p>
        )}

        {grants.data && grants.data.length > 0 ? (
          <div className="divide-y divide-line rounded-xl border border-line">
            {grants.data.map((g) => (
              <ProxyGrantRow
                key={`${g.node_id}-${g.generation}`}
                grant={g}
                servers={serverList}
                serverName={serverName}
                editing={editing === g.node_id}
                onToggleEdit={() =>
                  setEditing(editing === g.node_id ? null : g.node_id)
                }
                onSave={async (enabled, serverIds) => {
                  await act(async () => {
                    await call(
                      `/api/v1/proxy-grants/${encodeURIComponent(g.node_id)}`,
                      "PUT",
                      {
                        generation: g.generation,
                        enabled,
                        server_ids: serverIds,
                      },
                    );
                    setEditing(null);
                  }, `节点「${g.node_id}」授权已更新`);
                }}
                onRotate={async () => {
                  if (
                    !(await confirmAction(
                      `确认轮换节点「${g.node_id}」的边车令牌？旧令牌将立即失效，需更新该代理节点的 VANE_SIDECAR_TOKEN。`,
                    ))
                  )
                    return;
                  void act(async () => {
                    const rotated = await call<ProxyGrantToken>(
                      `/api/v1/proxy-grants/${encodeURIComponent(g.node_id)}/rotate`,
                      "POST",
                      { generation: g.generation },
                    );
                    setIssued(rotated);
                  }, `节点「${g.node_id}」令牌已轮换`);
                }}
              />
            ))}
          </div>
        ) : grants.data ? (
          <p className="text-xs text-muted">
            尚未创建任何独立代理节点授权。
          </p>
        ) : null}
      </div>
    </Card>
  );
}

function ProxyGrantRow({
  grant,
  servers,
  serverName,
  editing,
  onToggleEdit,
  onSave,
  onRotate,
}: {
  grant: ProxyGrant;
  servers: Server[];
  serverName: (id: string) => string;
  editing: boolean;
  onToggleEdit: () => void;
  onSave: (enabled: boolean, serverIds: string[]) => Promise<void>;
  onRotate: () => Promise<void>;
}) {
  const [enabled, setEnabled] = useState(grant.enabled);
  const [serverIds, setServerIds] = useState<string[]>(grant.server_ids);
  const [saving, setSaving] = useState(false);

  const toggleServer = (id: string) =>
    setServerIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );

  return (
    <div className="space-y-3 px-4 py-3 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Shield size={14} className="shrink-0 text-muted" />
          <code className="font-mono font-medium text-ink wrap-anywhere">
            {grant.node_id}
          </code>
          <Badge tone={grant.enabled ? "good" : "neutral"} dot>
            {grant.enabled ? "已启用" : "已停用"}
          </Badge>
          <span className="font-mono text-[11px] text-muted">
            代次 #{grant.generation}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <Button size="sm" variant="secondary" onClick={onToggleEdit}>
            {editing ? "收起编辑" : "编辑授权"}
          </Button>
          <Button size="sm" variant="danger" onClick={() => void onRotate()}>
            <RefreshCw size={12} />
            轮换令牌
          </Button>
        </div>
      </div>

      <p className="text-secondary wrap-anywhere">
        授权媒体服务器：
        {grant.server_ids.length
          ? grant.server_ids.map(serverName).join("、")
          : "无（该节点暂不可路由任何实例）"}
      </p>

      {editing && (
        <div className="space-y-3 rounded-lg border border-line bg-subtle/40 p-3">
          <Switch
            checked={enabled}
            onChange={setEnabled}
            label="启用该代理节点授权"
          />
          {servers.length > 0 && (
            <div className="flex flex-wrap gap-3">
              {servers.map((s) => (
                <label
                  key={s.id}
                  className="inline-flex cursor-pointer items-center gap-1.5 text-ink"
                >
                  <input
                    type="checkbox"
                    checked={serverIds.includes(s.id)}
                    onChange={() => toggleServer(s.id)}
                  />
                  <span className="wrap-anywhere">{s.name}</span>
                </label>
              ))}
            </div>
          )}
          <div className="flex justify-end gap-2">
            <Button size="sm" variant="ghost" onClick={onToggleEdit}>
              取消
            </Button>
            <Button
              size="sm"
              loading={saving}
              onClick={async () => {
                setSaving(true);
                try {
                  await onSave(enabled, serverIds);
                } finally {
                  setSaving(false);
                }
              }}
            >
              保存授权
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
