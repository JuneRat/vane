import { Open115AppIdInline, type Open115Settings } from "../../components/domain/Open115AppIdInline";
import { AccountProfile, AccountSpace } from "./AccountProfile";
import { Button, ButtonLink } from "../../components/ui/Button";
import { useState } from "react";
import { useConsole, usePageAction } from "../../lib/console";
import { useRoute, navigate, href } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { expiry, expiryTone } from "../../lib/format";
import { accountStatuses, accountTones } from "../../lib/labels";
import {
  driverOf, eventLogin, loginDrivers,
  supportsOfflineDownload, supportsOrganizer,
} from "../../lib/drivers";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { AccountEditor } from "./AccountEditor";
import { QrAuthFlow } from "../../components/domain/QrAuthFlow";
import { CombinedAuthFlow } from "../../components/domain/CombinedAuthFlow";
import { EventAuthorization } from "../../components/domain/EventSync";
import { QuotaMeter } from "../../components/domain/QuotaMeter";
import { Modal } from "../../components/ui/Modal";
import { Tabs } from "../../components/ui/Tabs";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { EmptyState } from "../../components/ui/EmptyState";
import type { Account, Task, RegisteredDriver } from "../../api";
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
      "/api/v1/sync-tasks",
    );
  const { act } = usePageAction(query.reload);
  const add = !accountId && route.query.get("add");
  const destination = add === "overview" ? "overview" : add === "task" ? "tasks/new"
    : add === "downloads" || add === "organizer" ? `storage/${add}` : null;
  const [modal, setModal] = useState(false);
  const list = Array.isArray(query.data) ? query.data : [];
  const account =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  const catalog = usePollingQuery<RegisteredDriver[]>(call, accountId ? null : "/api/v1/drivers");
  const drivers = accountId ? [driverOf(account)].filter(d => d.capabilities.deviceLogin) : loginDrivers(catalog.data);
  const activeDriver = driverOf(account);
  const canLogin = drivers.length > 0;

  const openAuthorization = () => setModal(true);

  const section =
    resolved.accountSection === "auth" || resolved.accountSection === "settings"
      ? resolved.accountSection
      : "overview";

  const closeModal = () => {
    setModal(false);
    if (destination) navigate(destination);
  };

  const completeAuthorization = (createdId?: string) => {
    setModal(false);
    if (createdId && !account && (destination === "tasks/new" || destination === "overview")) {
      navigate(destination, {account_id: createdId});
    } else if (createdId && !account && !destination) navigate("storage/sources/" + createdId);
    else if (destination) navigate(destination);
    else void query.reload();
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
                  aria-label="返回网盘账号列表"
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
                    网盘授权 {expiry(account.refresh_token_expires_at)}
                    {activeDriver.capabilities.events
                      ? ` · 事件同步${eventLogin(account.events).label}`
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
                {canLogin && section !== "auth" && <Button size="sm" onClick={openAuthorization}>
                  <QrCode size={13} />
                  扫码更新登录
                </Button>}
              </div>
            </div>

            <Tabs label="网盘账号详情"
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
                    title="关联同步目录"
                    flush
                    actions={activeDriver.capabilities.sync &&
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
                          此网盘账号尚未关联同步目录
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
                  title="基础授权"
                  description={canLogin ? `接入方式：${activeDriver.authLabel}` : "当前驱动未提供扫码登录。"}
                >
                  <div className="space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-subtle/40 px-3.5 py-2.5 text-xs">
                      <span className="text-muted">当前状态</span>
                      <span className={`font-medium ${expiryTone(account.refresh_token_expires_at)}`}>
                        {accountStatuses[account.status] ?? account.status} ·{" "}
                        {expiry(account.refresh_token_expires_at)}
                      </span>
                    </div>
                    {canLogin && <Button onClick={openAuthorization}>
                      <QrCode size={14} />
                      扫码更新登录
                    </Button>}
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
          <p className="py-6 text-xs text-muted">正在读取网盘账号详情…</p>
        )
      ) : (
        <Card
          title="已连接的网盘账号"
          description="登录后，可用同一网盘账号同步、整理和下载文件。"
          actions={canLogin && list.length > 0 &&
            <Button size="sm" onClick={openAuthorization}>
              <Plus size={14} />
              添加网盘账号
            </Button>
          }
        >
          {catalog.error && <p role="alert">无法读取驱动列表，请刷新重试。</p>}
          {catalog.data && !canLogin && <p role="status">暂无可用的扫码登录驱动。</p>}
          {!query.data ? (
            <p className="text-sm text-muted">{query.error ? "请刷新重试" : "正在读取网盘账号…"}</p>
          ) : list.length === 0 ? (
            <EmptyState
              icon={Cloud}
              title="尚未接入任何网盘账号"
              description={canLogin ? "添加账号时按提示完成授权。" : undefined}
              action={canLogin &&
                <Button onClick={openAuthorization}>
                  <Plus size={14} />
                  添加网盘账号
                </Button>
              }
            />
          ) : (
            <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
              {list.map((a) => {
                const drv = driverOf(a);
                const eventStatus = eventLogin(a.events);
                const expiresIn = Date.parse(a.refresh_token_expires_at) - Date.now();
                const limited = Object.values(a.quota_state.window_snapshot?.breakers || {})
                  .some((b) => ["open", "half_open"].includes(b.state.toLowerCase()));
                return (
                  <article
                    key={a.id}
                    aria-label={`网盘账号 ${a.name}`}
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
                        {expiresIn <= 30 * 86400000 && (
                          <Badge tone={expiresIn <= 0 ? "danger" : "warn"}>
                            登录凭据 {expiry(a.refresh_token_expires_at)}
                          </Badge>
                        )}
                        {limited && <Badge tone="warn">部分请求受限</Badge>}
                        {drv.capabilities.events && (
                          <Badge tone={eventStatus.tone} dot>
                            事件同步{eventStatus.label}
                          </Badge>
                        )}
                        {a.events?.coverage_gap && (
                          <Badge tone="warn">存在覆盖缺口</Badge>
                        )}
                      </div>

                    </div>

                    {tasks.data && <p className="text-sm text-secondary">{tasks.data.filter(t => t.account_id === a.id).length} 个同步目录</p>}
                    {drv.capabilities.profile && <AccountSpace key={a.token_version} account={a} />}
                    <div className="flex flex-wrap items-center justify-end gap-2 border-t border-line pt-3">
                      {a.status === "ACTIVE" && supportsOrganizer(a) && drv.capabilities.sync && <ButtonLink size="sm" variant="primary" href={href("storage/files", {account_id:a.id})}>文件管理</ButtonLink>}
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
                        管理网盘账号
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

      {canLogin && (modal || destination) && (
        <AccountAuthorization account={account} list={Array.isArray(query.data) ? list : undefined}
          drivers={drivers} act={act} onClose={closeModal} onCreated={completeAuthorization} />
      )}
    </div>
  );
}

type AuthorizationProps = {
  account?: Account;
  list?: Account[];
  act: import("../../api").Action;
  onClose: () => void;
  onCreated: (id?: string) => void;
};

type Driver = ReturnType<typeof driverOf>;

export function AccountAuthorization({ drivers, ...props }: AuthorizationProps & { drivers: Driver[] }) {
  const [choice, choose] = useState<string>();
  const driver = choice ? drivers.find(d => d.id === choice) : drivers.length === 1 ? drivers[0] : undefined;
  if (!driver) return (
    <Modal title="选择网盘类型" size="md" onClose={props.onClose}>
      {drivers.map(d => <Button key={d.id} onClick={() => choose(d.id)}>{d.name}</Button>)}
    </Modal>
  );
  return <DeviceAuthorization key={driver.id} {...props} activeDriver={driver} />;
}

function DeviceAuthorization({ account, list, activeDriver, act, onClose, onCreated: completeAuthorization }:
  AuthorizationProps & { activeDriver: Driver }) {
  const { call } = useConsole();
  const settings = usePollingQuery<Open115Settings>(call, "/api/v1/settings/" + activeDriver.id);
  const [invalid, setInvalid] = useState(false);
  const [saved, setSaved] = useState<Open115Settings>();
  const config = saved ?? settings.data;
  const [includeEvents, setIncludeEvents] = useState(!account || !!account.events?.enabled),
    [authName, setAuthName] = useState(account?.name),
    [authActive, setAuthActive] = useState(false),
    [authSaving, setAuthSaving] = useState(false);

  let number = 1;
  const names = new Set(list?.map(a => a.name));
  while (names.has(activeDriver.shortName + " " + number)) number++;
  const suggested = list ? activeDriver.shortName + " " + number : "";
  const canCombine = activeDriver.capabilities.combinedLogin && activeDriver.capabilities.events;
  const combined = canCombine && includeEvents;
  return (
    <Modal
      title={account ? `更新登录 · ${account.name}` : "添加网盘账号"}
      description={`${activeDriver.name} · ${config?.app_id && !invalid ? activeDriver.authLabel : "驱动配置"}`}
      size="md"
      onClose={() => { if (!authSaving) onClose(); }}
    >
      <div className="space-y-4">
        {settings.error && !config ? <div role="alert">{settings.error} <Button onClick={() => void settings.reload()}>重试</Button></div>
          : !config ? <p role="status">正在读取驱动配置…</p>
          : invalid || !config.app_id ? <>
            {invalid && <p role="alert">App ID 无效，请修改后重新授权。</p>}
            <Open115AppIdInline value={config} call={call} mode="auth-guard" defaultOpen
              onSaved={next => { setSaved(next); setInvalid(false); }} />
          </> : <>
            {canCombine && (
              <label className="flex items-start gap-2 text-sm text-ink">
                <input type="checkbox" className="mt-1" checked={combined}
                  disabled={authSaving || authActive}
                  onChange={e => setIncludeEvents(e.target.checked)} />
                <span>{account ? "同时更新并开启事件同步" : "开启事件同步（推荐）"}
                  <span className="block text-xs text-muted">
                    {combined ? "自动发现网盘文件变化，一次扫码即可完成两项授权。"
                      : account ? "仅更新基础授权，保留现有事件同步设置。"
                      : "可正常播放和手动同步。自动发现需要单独开启事件同步。"}
                  </span>
                </span>
              </label>
            )}
            {combined ? (
              <CombinedAuthFlow
                name={authName ?? suggested}
                onNameChange={setAuthName}
                onActiveChange={setAuthActive}
                onBasic={() => setIncludeEvents(false)}
                account={account}
                call={call}
                act={act}
                onSaving={setAuthSaving}
                appId={config.app_id}
                retryAfterSave={!!saved}
                onInvalid={() => setInvalid(true)}
                onCreated={completeAuthorization}
              />
            ) : (
              <QrAuthFlow
                name={authName ?? suggested}
                onNameChange={setAuthName}
                onActiveChange={setAuthActive}
                account={account}
                call={call}
                act={act}
                appId={config.app_id}
                retryAfterSave={!!saved}
                onInvalid={() => setInvalid(true)}
                onCreated={completeAuthorization}
              />
            )}
        </>}
      </div>
    </Modal>
  );
}
