import { useEffect, useState } from "react";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useRoute, navigate, href } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { driverOf, supportsOfflineDownload } from "../../lib/drivers";
import { accountStatuses, accountTones } from "../../lib/labels";
import { OfflineTasks } from "../accounts/OfflineTasks";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { Button, ButtonLink } from "../../components/ui/Button";
import { Drawer } from "../../components/ui/Drawer";
import { Select } from "../../components/ui/FormControls";
import { EmptyState } from "../../components/ui/EmptyState";
import { toast } from "../../components/ui/Toast";
import type { ApiKeyItem } from "../settings/ApiKeysSection";
import type { Account, Task } from "../../api";
import {
  ArrowUpRight,
  Code2,
  Copy,
  DownloadCloud,
  Plus,
} from "lucide-react";

async function copyText(text: string, label: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`已复制${label}`);
  } catch {
    toast("当前浏览器环境不支持一键复制，请手动选中复制", true);
  }
}

export function DownloadsPage() {
  const { call, seconds, overview, openDownload } = useConsole();
  const route = useRoute();
  const resolved = resolveRoute(route);
  const [apiDrawer, setApiDrawer] = useState(false);

  const accountsQuery = usePollingQuery<Account[]>(
    call,
    "/api/v1/accounts",
    seconds,
  );
  const tasksQuery = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");

  const accounts = accountsQuery.data || [];
  const eligible = accounts.filter(supportsOfflineDownload);
  const requestedId = route.query.get("account_id") || resolved.itemId || "";
  const selected =
    requestedId ? eligible.find((a) => a.id === requestedId) :
    eligible.find((a) => a.status === "ACTIVE") ||
    eligible[0];
  const quickAdd = route.query.get("add") === "1" && !!overview && !overview.recovery?.held;
  useEffect(() => {
    if (quickAdd && selected?.status === "ACTIVE") {
      openDownload(selected.id);
      navigate("storage/downloads", { account_id: selected.id });
    }
  }, [quickAdd, selected?.id, selected?.status, openDownload]);
  const selectedDriver = selected ? driverOf(selected) : undefined;
  const syncTasks = (tasksQuery.data || []).filter(
    (t) => selected && t.account_id === selected.id,
  );

  const origin =
    typeof window !== "undefined" ? window.location.origin : "http://127.0.0.1:10032";
  const endpointUrl = `${origin}/api/v1/push/downloads`;
  const keys = usePollingQuery<ApiKeyItem[]>(call, apiDrawer ? "/api/v1/api-keys" : null);
  const [keyId, setKeyId] = useState("");
  const grants = (keys.data ?? []).filter(k => k.enabled && !k.revoked_at && k.push && k.push.account_id === selected?.id);
  const grant = grants.find(k => k.id === keyId)?.push;
  const scriptExample = `// selectedLink 为待下载链接，jobId 为这次提交的唯一标识
GM_xmlhttpRequest({
  method: "POST",
  url: "${endpointUrl}",
  headers: {
    "Content-Type": "application/json",
    "Authorization": "Bearer <VANE_PUSH_KEY>",
    "Idempotency-Key": jobId
  },
  data: JSON.stringify({
    urls: [selectedLink],
    target: ${JSON.stringify(grant?.target ?? "<TARGET>")}
  })
});`;

  return (
    <div className="space-y-5">
      {accountsQuery.error && (
        <p
          role="alert"
          className="rounded-lg border border-warn-line bg-warn-soft px-3.5 py-2.5 text-xs text-warn"
        >
          网盘账号列表读取失败：{accountsQuery.error}
        </p>
      )}

      {accountsQuery.loading && !accountsQuery.data ? (
        <p className="py-6 text-xs text-muted">正在读取支持云下载的网盘账号…</p>
      ) : accountsQuery.error && !accountsQuery.data ? null : !selected ? (
        <Card title="云下载工作台">
          <EmptyState
            icon={DownloadCloud}
            title={requestedId ? "所选账号不支持云下载或已不可用" : "暂无支持云下载的网盘账号"}
            description="添加支持云下载的账号后，可将磁力或 ed2k 链接下载到网盘目录。"
            action={requestedId ? <ButtonLink href={href("storage/downloads")}>重新选择账号</ButtonLink> :
              <ButtonLink variant="primary" href={href("storage/sources", { add: "downloads" })}>
                <Plus size={14} />
                添加网盘账号
              </ButtonLink>
            }
          />
        </Card>
      ) : (
        <>
          <Card
            title="下载账号"
            description="下载到同步任务目录后，可通过该任务入库。"
            actions={
              <>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => setApiDrawer(true)}
                >
                  <Code2 size={13} />
                  脚本接入参数
                </Button>
                <ButtonLink
                  variant="ghost"
                  size="sm"
                  href={href(`storage/sources/${selected.id}`)}
                >
                  管理网盘账号
                  <ArrowUpRight size={13} />
                </ButtonLink>
              </>
            }
          >
            <div className="flex flex-wrap items-center justify-between gap-3">
              {eligible.length > 1 ? (
                <div className="flex min-w-[220px] flex-1 items-center gap-2 sm:max-w-md">
                  <Select
                    aria-label="选择下载账号"
                    value={selected.id}
                    onChange={(e) =>
                      navigate("storage/downloads", { account_id: e.target.value })
                    }
                  >
                    {eligible.map((a) => {
                      const d = driverOf(a);
                      return (
                        <option key={a.id} value={a.id}>
                          [{d.shortName}] {a.name}（
                          {accountStatuses[a.status] ?? a.status}）
                        </option>
                      );
                    })}
                  </Select>
                </div>
              ) : (
                <div className="flex flex-wrap items-center gap-2 text-sm font-medium text-ink">
                  <span>{selected.name}</span>
                  {selectedDriver && (
                    <Badge tone="neutral">{selectedDriver.name}</Badge>
                  )}
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2">
                <Badge
                  tone={
                    accountTones[
                      selected.status as keyof typeof accountTones
                    ] || "neutral"
                  }
                  dot
                >
                  {accountStatuses[selected.status] ?? selected.status}
                </Badge>
                {syncTasks.length > 0 && (
                  <Badge tone="info">关联 {syncTasks.length} 个同步任务</Badge>
                )}
              </div>
            </div>
          </Card>

          <OfflineTasks
            key={`tasks:${selected.id}:${selected.status}`}
            account={selected}
            syncTasks={syncTasks}
          />

          {apiDrawer && (
            <Drawer
              title="云下载 API / 脚本接入参数"
              description={`下载账号：${selected.name}（${driverOf(selected).name}）`}
              size="md"
              onClose={() => setApiDrawer(false)}
            >
              <div className="space-y-5 text-xs">
                <section className="space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="font-semibold text-ink">投递接口（POST）</h3>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => void copyText(endpointUrl, "接口地址")}
                    >
                      <Copy size={12} />
                      复制地址
                    </Button>
                  </div>
                  <code className="block rounded-lg border border-line bg-subtle/50 px-3 py-2 font-mono text-[11px] text-ink wrap-anywhere">
                    {endpointUrl}
                  </code>
                </section>

                <section className="space-y-2">
                  <h3 className="font-semibold text-ink">选择受限推送目标</h3>
                  <p>在 <a href={href("settings/webhook")} className="text-accent underline">设置 → API 与集成</a> 签发「受限推送」密钥，每把密钥仅允许一个账号和保存位置。</p>
                  <Select aria-label="脚本推送目标" value={grant ? keyId : ""} onChange={e => setKeyId(e.target.value)}>
                    <option value="">手动填写目标标识</option>
                    {grants.map(k => <option key={k.id} value={k.id}>{k.name} · {k.push?.target}</option>)}
                  </Select>
                  {keys.error && <p role="alert">无法读取密钥列表，可使用受限密钥查询目标。</p>}
                  <p>也可使用同一密钥调用 <code>GET /api/v1/push/targets</code>，将返回的 target 填入示例。仅为密钥启用默认位置后才可省略 target。</p>
                </section>

                <section className="space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="font-semibold text-ink">油猴脚本调用示例</h3>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => void copyText(scriptExample, "脚本示例")}
                    >
                      <Copy size={12} />
                      复制代码
                    </Button>
                  </div>
                  <pre className="overflow-x-auto rounded-xl border border-line bg-subtle/50 p-3 font-mono text-[11px] leading-relaxed text-ink">
                    {scriptExample}
                  </pre>
                  <p className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-[11px] leading-relaxed text-warn">
                    将 &lt;VANE_PUSH_KEY&gt; 替换为对应的受限密钥。每次新提交使用新的 jobId，重试同一内容时沿用原值。逐条检查 results 中的 status，unknown 时先核对下载列表。请勿分享含密钥的脚本。
                  </p>
                </section>
              </div>
            </Drawer>
          )}
        </>
      )}
    </div>
  );
}
