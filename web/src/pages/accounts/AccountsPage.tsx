import { Progress } from "../../components/ui/Progress";
import { AccountProfile } from "./AccountProfile";
import { OfflineTasks } from "./OfflineTasks";
import { Button, ButtonLink } from "../../components/ui/Button";
import { useState } from "react";
import { useConsole, usePageAction } from "../../lib/console";
import { useRoute, navigate, href } from "../../lib/router";
import { expiry, expiryTone } from "../../lib/format";
import { accountStatuses, accountTones } from "../../lib/labels";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { AccountEditor } from "./AccountEditor";
import { QrAuthFlow } from "../../components/domain/QrAuthFlow";
import { CombinedAuthFlow } from "../../components/domain/CombinedAuthFlow";
import {
  Open115AppIdInline,
  type Open115Settings,
} from "../../components/domain/Open115AppIdInline";
import { EventAuthorization } from "../../components/domain/EventSync";
import { QuotaMeter } from "../../components/domain/QuotaMeter";
import { Modal } from "../../components/ui/Modal";
import { Tabs, SegmentedControl } from "../../components/ui/Tabs";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { EmptyState } from "../../components/ui/EmptyState";
import type { Account, Task } from "../../api";
import {
  ArrowLeft,
  ArrowUpRight,
  Cloud,
  DownloadCloud,
  Plus,
  QrCode,
} from "lucide-react";

export function AccountsPage() {
  const { call, seconds } = useConsole(),
    route = useRoute();
  const query = usePollingQuery<Account[] | Account>(
      call,
      "/api/v1/accounts" + (route.id ? "/" + route.id : ""),
      seconds,
    ),
    tasks = usePollingQuery<Task[]>(
      call,
      route.id ? "/api/v1/sync-tasks" : null,
    ),
    appSettings = usePollingQuery<Open115Settings>(
      call,
      !route.id ? "/api/v1/settings/115" : null,
      seconds,
    );
  const { act } = usePageAction(query.reload);
  const [modal, setModal] = useState(false);
  const [authMode, setAuthMode] = useState("combined"),
    [authSaving, setAuthSaving] = useState(false);

  const list = Array.isArray(query.data) ? query.data : [];
  const account =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  const section = route.section || "overview";

  return (
    <div className="space-y-5">
      {query.error && (
        <p
          role="alert"
          className="rounded-lg border border-warn-line bg-warn-soft px-3.5 py-2.5 text-xs text-warn"
        >
          数据可能过期：{query.error}
        </p>
      )}

      {route.id ? (
        account ? (
          <>
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex min-w-0 items-center gap-3">
                <ButtonLink variant="ghost" size="icon" href="#/accounts" aria-label="返回账号列表">
                  <ArrowLeft size={16} />
                </ButtonLink>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="text-lg font-semibold tracking-tight text-ink wrap-anywhere">
                      {account.name}
                    </h2>
                    <Badge
                      tone={
                        accountTones[account.status as keyof typeof accountTones] ||
                        "neutral"
                      }
                      dot
                    >
                      {accountStatuses[account.status] ?? account.status}
                    </Badge>
                  </div>
                  <p className={`text-xs ${expiryTone(account.refresh_token_expires_at)}`}>
                    OpenAPI 授权 {expiry(account.refresh_token_expires_at)} · 事件同步
                    {account.events?.enabled ? "运行中" : account.events?.configured ? "已暂停" : "未授权"}
                  </p>
                </div>
              </div>
              <Button size="sm" onClick={() => setModal(true)}>
                <QrCode size={13} />
                扫码更新授权
              </Button>
            </div>

            <Tabs
              items={[
                ["overview", "资料与配额"],
                ["offline", "云下载"],
                ["auth", "授权与事件同步"],
                ["settings", "限流与设置"],
              ]}
              value={section}
              onChange={(s) => navigate(`accounts/${account.id}/${s}`)}
            />

            {section === "overview" ? (
              <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
                <Card title="115 账号资料与云下载额度">
                  <AccountProfile
                    key={`${account.id}:${account.token_version}:${account.status}`}
                    account={account}
                  />
                </Card>
                <div className="space-y-5">
                  <Card title="接口配额与熔断">
                    <QuotaMeter a={account} />
                  </Card>
                  <Card
                    title="关联同步任务"
                    flush
                    actions={
                      <ButtonLink
                        size="sm"
                        href={href("tasks/new", { account_id: account.id })}
                      >
                        <Plus size={12} />
                        新建任务
                      </ButtonLink>
                    }
                  >
                    {tasks.error && (
                      <p role="alert" className="px-4 py-3 text-xs text-warn">
                        关联任务读取失败：{tasks.error}
                      </p>
                    )}
                    {!tasks.data && !tasks.error && (
                      <p className="px-4 py-4 text-xs text-muted">正在读取关联任务…</p>
                    )}
                    {tasks.data &&
                      !tasks.data.some((t) => t.account_id === account.id) && (
                        <p className="px-4 py-6 text-center text-xs text-muted">
                          此账号尚未关联同步任务
                        </p>
                      )}
                    <div className="divide-y divide-line">
                      {tasks.data
                        ?.filter((t) => t.account_id === account.id)
                        .map((t) => (
                          <a
                            className="group flex items-center justify-between gap-3 px-4 py-3 text-ink transition-colors hover:bg-subtle/60 hover:no-underline"
                            key={t.id}
                            href={href(`tasks/${t.id}/sync`)}
                          >
                            <div className="min-w-0">
                              <div className="text-[13px] font-medium group-hover:text-accent">
                                {t.name}
                              </div>
                              <div className="font-mono text-[11px] text-muted wrap-anywhere">
                                {t.remote_root_path} → {t.local_root}
                              </div>
                            </div>
                            <ArrowUpRight size={14} className="shrink-0 text-muted" />
                          </a>
                        ))}
                    </div>
                  </Card>
                </div>
              </div>
            ) : section === "offline" ? (
              <OfflineTasks
                key={`${account.id}:${account.token_version}:${account.status}`}
                account={account}
              />
            ) : section === "auth" ? (
              <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
                <Card
                  title="OpenAPI 授权"
                  description="承担目录扫描、增量同步、播放直链与账号资料读取"
                >
                  <div className="space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-subtle/40 px-3.5 py-2.5 text-xs">
                      <span className="text-muted">当前状态</span>
                      <span className={`font-medium ${expiryTone(account.refresh_token_expires_at)}`}>
                        {accountStatuses[account.status] ?? account.status} ·{" "}
                        {expiry(account.refresh_token_expires_at)}
                      </span>
                    </div>
                    <Button onClick={() => setModal(true)}>
                      <QrCode size={14} />
                      扫码更新授权（推荐双凭据）
                    </Button>
                  </div>
                </Card>
                <EventAuthorization account={account} call={call} act={act} />
              </div>
            ) : (
              <AccountEditor
                key={account.id}
                account={account}
                tasks={tasks.data || []}
                call={call}
                act={act}
              />
            )}
          </>
        ) : (
          <p className="py-6 text-xs text-muted">正在读取账号详情…</p>
        )
      ) : (
        <>
          <Open115AppIdInline
            value={appSettings.data}
            call={call}
            onSaved={async () => {
              await appSettings.reload();
            }}
          />

          <Card
            title="已接入的 115 账号"
            description="点击账号查看资料、空间配额、双凭据授权与云下载"
            actions={
              <Button onClick={() => setModal(true)}>
                <Plus size={14} />
                添加 115 账号
              </Button>
            }
          >
            {list.length === 0 ? (
              <EmptyState
                icon={Cloud}
                title="尚未接入 115 账号"
                description="保存 115 OpenAPI App ID 后，点击右上角即可扫码授权接入。"
                action={
                  <Button onClick={() => setModal(true)}>
                    <QrCode size={14} />
                    扫码添加 115 账号
                  </Button>
                }
              />
            ) : (
              <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
                {list.map((a) => {
                  const used = a.quota_state.window_snapshot?.windows?.minute || 0;
                  const max = a.limits.qpm;
                  return (
                    <article
                      key={a.id}
                      aria-label={`账号 ${a.name}`}
                      className="flex flex-col justify-between gap-4 rounded-xl border border-line bg-subtle/25 p-4 transition-colors hover:border-line-strong"
                    >
                      <div className="space-y-3">
                        <div className="flex items-start justify-between gap-2">
                          <a
                            className="min-w-0 text-[15px] font-semibold text-ink wrap-anywhere hover:text-accent hover:no-underline"
                            href={href(`accounts/${a.id}`)}
                          >
                            {a.name}
                          </a>
                          <Badge
                            tone={
                              accountTones[a.status as keyof typeof accountTones] ||
                              "neutral"
                            }
                            dot
                          >
                            {accountStatuses[a.status] ?? a.status}
                          </Badge>
                        </div>

                        <div className="flex flex-wrap items-center gap-2 text-xs">
                          <Badge
                            tone={
                              Date.parse(a.refresh_token_expires_at) <= Date.now()
                                ? "danger"
                                : Date.parse(a.refresh_token_expires_at) <=
                                    Date.now() + 30 * 86400000
                                  ? "warn"
                                  : "neutral"
                            }
                          >
                            OpenAPI {expiry(a.refresh_token_expires_at)}
                          </Badge>
                          <Badge
                            tone={
                              !a.events?.configured
                                ? "neutral"
                                : a.events.enabled
                                  ? "good"
                                  : "warn"
                            }
                            dot
                          >
                            事件同步
                            {a.events?.configured
                              ? a.events.enabled
                                ? "已启用"
                                : "已暂停"
                              : "未授权"}
                          </Badge>
                          {a.events?.coverage_gap && (
                            <Badge tone="warn">存在覆盖缺口</Badge>
                          )}
                        </div>

                        <div className="space-y-1.5 border-t border-line pt-3">
                          <div className="flex items-center justify-between text-[11px] text-muted">
                            <span>接口分钟配额</span>
                            <span className="font-mono tabular-nums text-secondary">
                              {used} / {max}
                            </span>
                          </div>
                          <Progress max={max} value={used} />
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center justify-end gap-2 border-t border-line pt-3">
                        <ButtonLink
                          variant="ghost"
                          size="sm"
                          href={href(`accounts/${a.id}/offline`)}
                        >
                          <DownloadCloud size={13} />
                          云下载
                        </ButtonLink>
                        <ButtonLink
                          variant="secondary"
                          size="sm"
                          href={href(`accounts/${a.id}`)}
                        >
                          管理账号
                          <ArrowUpRight size={13} />
                        </ButtonLink>
                      </div>
                    </article>
                  );
                })}
              </div>
            )}
          </Card>
        </>
      )}

      {modal && (
        <Modal
          title={account ? `更新授权 · ${account.name}` : "添加 115 账号"}
          description="推荐使用一次扫码同时完成 OpenAPI 与事件同步授权"
          size="md"
          onClose={() => {
            if (!authSaving) {
              setModal(false);
              setAuthMode("combined");
            }
          }}
        >
          <div className="space-y-4">
            <SegmentedControl
              label="授权方式"
              value={authMode}
              onChange={(v) => {
                if (!authSaving) setAuthMode(v);
              }}
              items={[
                ["combined", "一次扫码（OpenAPI + 事件）"],
                ["openapi", "仅 OpenAPI（旧分步）"],
              ]}
            />
            {authMode === "combined" ? (
              <CombinedAuthFlow
                account={account}
                call={call}
                act={act}
                onSaving={setAuthSaving}
                onCreated={() => {
                  setAuthSaving(false);
                  setModal(false);
                  setAuthMode("combined");
                  void query.reload();
                }}
              />
            ) : (
              <QrAuthFlow
                account={account}
                call={call}
                act={act}
                onCreated={() => {
                  setModal(false);
                  setAuthMode("combined");
                  void query.reload();
                }}
              />
            )}
          </div>
        </Modal>
      )}
    </div>
  );
}
