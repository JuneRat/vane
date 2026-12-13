import { Progress } from "../../components/ui/Progress";
import { AccountProfile } from "./AccountProfile";
import { Button, ButtonLink } from "../../components/ui/Button";
import { useState } from "react";
import { useConsole, usePageAction } from "../../lib/console";
import { useRoute, navigate, href } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { expiry, expiryTone } from "../../lib/format";
import { accountStatuses, accountTones } from "../../lib/labels";
import {
  DRIVERS,
  driverOf,
  supportsOfflineDownload,
  type DriverId,
} from "../../lib/drivers";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { AccountEditor } from "./AccountEditor";
import { QrAuthFlow } from "../../components/domain/QrAuthFlow";
import { CombinedAuthFlow } from "../../components/domain/CombinedAuthFlow";
import type { Open115Settings } from "../../components/domain/Open115AppIdInline";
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
  const resolved = resolveRoute(route);
  const accountId = resolved.sub === "sources" ? resolved.itemId : undefined;
  const query = usePollingQuery<Account[] | Account>(
      call,
      "/api/v1/accounts" + (accountId ? "/" + accountId : ""),
      seconds,
    ),
    tasks = usePollingQuery<Task[]>(
      call,
      accountId ? "/api/v1/sync-tasks" : null,
    ),
    app115 = usePollingQuery<Open115Settings>(
      call,
      !accountId ? "/api/v1/settings/115" : null,
      seconds,
    );
  const { act } = usePageAction(query.reload);
  const [modal, setModal] = useState(false);
  const [selectedDriver, setSelectedDriver] = useState<DriverId>("115");
  const [authMode, setAuthMode] = useState("combined"),
    [authSaving, setAuthSaving] = useState(false);

  const list = Array.isArray(query.data) ? query.data : [];
  const account =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  const activeDriver = account ? driverOf(account.driver_kind) : driverOf(selectedDriver);
  const section =
    resolved.accountSection === "auth" || resolved.accountSection === "settings"
      ? resolved.accountSection
      : "overview";

  const closeModal = () => {
    if (!authSaving) {
      setModal(false);
      setAuthMode("combined");
    }
  };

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

      {accountId ? (
        account ? (
          <>
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex min-w-0 items-center gap-3">
                <ButtonLink
                  variant="ghost"
                  size="icon"
                  href="#/storage/sources"
                  aria-label="返回存储源列表"
                >
                  <ArrowLeft size={16} />
                </ButtonLink>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="text-lg font-semibold tracking-tight text-ink wrap-anywhere">
                      {account.name}
                    </h2>
                    <Badge tone="neutral">{activeDriver.name}</Badge>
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
                    OpenAPI 授权 {expiry(account.refresh_token_expires_at)}
                    {activeDriver.capabilities.events
                      ? ` · 事件同步${
                          account.events?.enabled
                            ? "运行中"
                            : account.events?.configured
                              ? "已暂停"
                              : "未授权"
                        }`
                      : ""}
                  </p>
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {supportsOfflineDownload(account) && (
                  <ButtonLink
                    variant="secondary"
                    size="sm"
                    href={href("storage/downloads", { account_id: account.id })}
                  >
                    <DownloadCloud size={13} />
                    前往云下载
                  </ButtonLink>
                )}
                <Button size="sm" onClick={() => setModal(true)}>
                  <QrCode size={13} />
                  扫码更新登录
                </Button>
              </div>
            </div>

            <Tabs
              items={[
                ["overview", "概览与配额"],
                ["auth", "登录与事件凭证"],
                ["settings", "限流与参数"],
              ]}
              value={section}
              onChange={(s) => navigate(`storage/sources/${account.id}`, { tab: s })}
            />

            {section === "overview" ? (
              <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
                {activeDriver.capabilities.profile && (
                  <Card title={`${activeDriver.shortName} 账号资料与网盘空间`}>
                    <AccountProfile
                      key={`${account.id}:${account.token_version}:${account.status}`}
                      account={account}
                    />
                  </Card>
                )}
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
                          此存储源尚未关联同步任务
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
            ) : section === "auth" ? (
              <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
                <Card
                  title={`${activeDriver.name} 登录凭据`}
                  description={`接入方式：${activeDriver.authLabel}；承担目录扫描、增量同步与 302 播放取链`}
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
                      扫码更新登录（推荐双凭据）
                    </Button>
                  </div>
                </Card>
                {activeDriver.capabilities.events && (
                  <EventAuthorization account={account} call={call} act={act} />
                )}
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
          <p className="py-6 text-xs text-muted">正在读取存储源详情…</p>
        )
      ) : (
        <Card
          title="已接入的存储源"
          description="登录后，可用同一网盘账号同步、整理和下载文件。"
          actions={list.length > 0 &&
            <Button size="sm" onClick={() => setModal(true)}>
              <Plus size={14} />
              添加存储源
            </Button>
          }
        >
          {!query.data ? (
            <p className="text-sm text-muted">{query.error ? "请刷新重试" : "正在读取网盘账号…"}</p>
          ) : list.length === 0 ? (
            <EmptyState
              icon={Cloud}
              title="尚未接入任何存储源"
              description="添加 115 账号时，可在弹窗内填写 App ID，再扫码授权。"
              action={
                <Button onClick={() => setModal(true)}>
                  <Plus size={14} />
                  添加存储源
                </Button>
              }
            />
          ) : (
            <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
              {list.map((a) => {
                const drv = driverOf(a.driver_kind);
                const used = a.quota_state.window_snapshot?.windows?.minute || 0;
                const max = a.limits.qpm;
                return (
                  <article
                    key={a.id}
                    aria-label={`存储源 ${a.name}`}
                    className="flex flex-col justify-between gap-4 rounded-xl border border-line bg-subtle/25 p-4 transition-colors hover:border-line-strong"
                  >
                    <div className="space-y-3">
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <a
                              className="min-w-0 text-[15px] font-semibold text-ink wrap-anywhere hover:text-accent hover:no-underline"
                              href={href(`storage/sources/${a.id}`)}
                            >
                              {a.name}
                            </a>
                            <Badge tone="neutral">{drv.name}</Badge>
                          </div>
                        </div>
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
                          登录凭据 {expiry(a.refresh_token_expires_at)}
                        </Badge>
                        {drv.capabilities.events && (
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
                            事件监听
                            {a.events?.configured
                              ? a.events.enabled
                                ? "已启用"
                                : "已暂停"
                              : "未授权"}
                          </Badge>
                        )}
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
                      {supportsOfflineDownload(a) && (
                        <ButtonLink
                          variant="ghost"
                          size="sm"
                          href={href("storage/downloads", { account_id: a.id })}
                        >
                          <DownloadCloud size={13} />
                          云下载
                        </ButtonLink>
                      )}
                      <ButtonLink
                        variant="secondary"
                        size="sm"
                        href={href(`storage/sources/${a.id}`)}
                      >
                        管理存储源
                        <ArrowUpRight size={13} />
                      </ButtonLink>
                    </div>
                  </article>
                );
              })}
            </div>
          )}
        </Card>
      )}

      {modal && (
        <Modal
          title={account ? `更新登录 · ${account.name}` : "添加存储源"}
          description={
            account
              ? `当前驱动：${activeDriver.name}（${activeDriver.authLabel}）`
              : "选择存储驱动并按该驱动的方式完成接入登录"
          }
          size="md"
          onClose={closeModal}
        >
          <div className="space-y-4">
            {!account && (
              <div className="space-y-2">
                <div className="flex items-center justify-between text-xs">
                  <span className="font-medium text-secondary">选择存储驱动</span>
                  <a
                    href="#/storage/drivers"
                    onClick={closeModal}
                    className="inline-flex items-center gap-0.5 text-[11px] font-medium text-accent hover:underline"
                  >
                    驱动配置
                    <ArrowUpRight size={11} />
                  </a>
                </div>
                <div className="grid grid-cols-1 gap-2">
                  {DRIVERS.map((drv) => {
                    const selected = selectedDriver === drv.id;
                    const ready = drv.requiresGlobalConfig
                      ? !!app115.data?.app_id
                      : true;
                    return (
                      <button
                        key={drv.id}
                        type="button"
                        onClick={() => setSelectedDriver(drv.id)}
                        className={`flex w-full cursor-pointer items-center justify-between gap-3 rounded-xl border p-3 text-left transition-colors ${
                          selected
                            ? "border-accent-line bg-accent-soft/40"
                            : "border-line bg-surface hover:border-line-strong"
                        }`}
                      >
                        <div className="flex min-w-0 items-center gap-2.5">
                          <span className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-accent-line bg-surface font-mono text-xs font-bold text-accent">
                            {drv.shortName}
                          </span>
                          <div className="min-w-0">
                            <div className="text-[13px] font-semibold text-ink">
                              {drv.name}
                            </div>
                            <div className="text-[11px] text-muted">
                              {drv.authLabel}
                            </div>
                          </div>
                        </div>
                        <Badge tone={ready ? "good" : "warn"} dot>
                          {ready ? "驱动已就绪" : "需填 App ID"}
                        </Badge>
                      </button>
                    );
                  })}
                </div>
              </div>
            )}

            <SegmentedControl
              label="登录方式"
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
                onNavigateSettings={closeModal}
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
                onNavigateSettings={closeModal}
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
