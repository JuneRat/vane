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
import { loginMode, type Account, type Task } from "../../api";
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
  const endpointPath = selected
    ? `/api/v1/accounts/${selected.id}/offline-tasks`
    : "";
  const endpointUrl = `${origin}${endpointPath}`;
  const defaultDirId = syncTasks[0]?.remote_root_id || "0";
  const passwordMode = loginMode === "password" || loginMode === "managed";
  const tokenPlaceholder = passwordMode ? "<VANE_API_KEY>" : "<VANE_ADMIN_TOKEN>";
  const scriptExample = selected
    ? `GM_xmlhttpRequest({
  method: "POST",
  url: "${endpointUrl}",
  headers: {
    "Content-Type": "application/json",
    "Authorization": "Bearer ${tokenPlaceholder}"
  },
  data: JSON.stringify({
    urls: [selectedLink],
    wp_path_id: "${defaultDirId}"
  })
});`
    : "";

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
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="font-semibold text-ink">当前网盘账号 account_id</h3>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => void copyText(selected.id, "account_id")}
                    >
                      <Copy size={12} />
                      复制 ID
                    </Button>
                  </div>
                  <code className="block rounded-lg border border-line bg-subtle/50 px-3 py-2 font-mono text-[11px] text-ink wrap-anywhere">
                    {selected.id}
                  </code>
                </section>

                <section className="space-y-2">
                  <h3 className="font-semibold text-ink">目标目录 wp_path_id 速查</h3>
                  <div className="divide-y divide-line overflow-hidden rounded-xl border border-line">
                    <div className="flex items-center justify-between gap-2 px-3 py-2.5">
                      <div className="min-w-0">
                        <div className="font-medium text-ink">网盘根目录</div>
                        <div className="font-mono text-[11px] text-muted">/ · ID: 0</div>
                      </div>
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => void copyText("0", "根目录 ID")}
                      >
                        <Copy size={12} />
                        复制
                      </Button>
                    </div>
                    {syncTasks.map((t) => (
                      <div
                        key={t.id}
                        className="flex items-center justify-between gap-2 px-3 py-2.5"
                      >
                        <div className="min-w-0">
                          <div className="font-medium text-ink">{t.name}</div>
                          <div className="font-mono text-[11px] text-muted wrap-anywhere">
                            {t.remote_root_path} · ID: {t.remote_root_id}
                          </div>
                        </div>
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() =>
                            void copyText(t.remote_root_id, `「${t.name}」目录 ID`)
                          }
                        >
                          <Copy size={12} />
                          复制
                        </Button>
                      </div>
                    ))}
                  </div>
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
                    {passwordMode ? (
                      <>
                        当前为密码登录模式（无固定 <code className="font-mono">VANE_ADMIN_TOKEN</code>）。请先前往{" "}
                        <a
                          href="#/settings/security"
                          onClick={() => setApiDrawer(false)}
                          className="font-semibold underline"
                        >
                          设置 → 安全与密码
                        </a>{" "}
                        签发具有「云下载」权限的专用 API 密钥，再将 <code>&lt;VANE_API_KEY&gt;</code> 替换为该密钥。切勿公开分享含密钥的脚本。
                      </>
                    ) : (
                      <>
                        请将 <code>&lt;VANE_ADMIN_TOKEN&gt;</code> 替换为你的管理员令牌，或在{" "}
                        <a
                          href="#/settings/security"
                          onClick={() => setApiDrawer(false)}
                          className="font-semibold underline"
                        >
                          设置 → 安全与密码
                        </a>{" "}
                        签发仅限云下载权限的专用 API 密钥。油猴中使用 <code>GM_xmlhttpRequest</code> 可直接跨站投递，切勿公开分享含令牌的脚本。
                      </>
                    )}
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
