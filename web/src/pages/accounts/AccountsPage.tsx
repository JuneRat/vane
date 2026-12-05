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
import { Field, Select } from "../../components/ui/FormControls";
import { EventAuthorization } from "../../components/domain/EventSync";
import { QuotaMeter } from "../../components/domain/QuotaMeter";
import { Modal } from "../../components/ui/Modal";
import { Tabs } from "../../components/ui/Tabs";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import type { Account, Task } from "../../api";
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
    );
  const { act } = usePageAction(query.reload);
  const [modal, setModal] = useState(false);
  const [authMode, setAuthMode] = useState("combined"), [authSaving, setAuthSaving] = useState(false);
  const list = Array.isArray(query.data) ? query.data : [];
  const account =
    query.data && !Array.isArray(query.data) ? query.data : undefined;
  const section = route.section || "overview";
  return (
    <>
      {query.error && (
        <p
          role="alert"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          数据可能过期：{query.error}
        </p>
      )}
      {route.id ? (
        <>
          {account && (
            <>
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <h2 className="min-w-0 wrap-anywhere text-xl font-semibold">{account.name}</h2>
                <Badge
                  tone={
                    accountTones[account.status as keyof typeof accountTones] ||
                    "neutral"
                  }
                >
                  {accountStatuses[account.status] ?? account.status}
                </Badge>
              </div>
              <Tabs
                items={[
                  ["overview", "概览与配额"],
                  ["offline", "云下载"],
                  ["auth", "授权与事件同步"],
                  ["settings", "限流与设置"],
                ]}
                value={section}
                onChange={(s) => navigate(`accounts/${account.id}/${s}`)}
              />
              {section === "overview" ? (
                <>
                  <Card title="115 账号资料">
                    <AccountProfile key={`${account.id}:${account.token_version}:${account.status}`} account={account} />
                  </Card>
                  <Card title="配额与授权">
                    <QuotaMeter a={account} />
                  </Card>
                  <Card title="关联任务" actions={<ButtonLink href={href("tasks/new", { account_id: account.id })}>新建同步任务</ButtonLink>}>
                    {tasks.error && <p role="alert" className="text-sm text-warn">关联任务读取失败：{tasks.error}</p>}
                    {!tasks.data && !tasks.error && <p className="text-sm text-muted">正在读取关联任务…</p>}
                    {tasks.data && !tasks.data.some((t) => t.account_id === account.id) && <p className="py-3 text-sm text-muted">此账号尚未关联同步任务。</p>}
                    {tasks.data
                      ?.filter((t) => t.account_id === account.id)
                      .map((t) => (
                        <a
                          className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent flex min-w-0 flex-wrap items-center gap-2.5 border-b border-line py-[18px] text-ink hover:text-accent hover:no-underline last:border-b-0 md:gap-[18px]"
                          key={t.id}
                          href={href(`tasks/${t.id}/sync`)}
                        >
                          {t.name}
                          <span className="text-xs">{t.remote_root_path}</span>
                        </a>
                      ))}
                  </Card>
                </>
              ) : section === "offline" ? (
                <OfflineTasks key={`${account.id}:${account.token_version}:${account.status}`} account={account} />
              ) : section === "auth" ? (
                <>
                  <Card title="OpenAPI 授权">
                    <p className="my-2.5 wrap-anywhere text-muted">
                      {accountStatuses[account.status] ?? account.status} ·{" "}
                      {expiry(account.refresh_token_expires_at)}
                    </p>
                    <Button onClick={() => setModal(true)}>
                      扫码更新授权
                    </Button>
                  </Card>
                  <EventAuthorization account={account} call={call} act={act} />
                </>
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
          )}
        </>
      ) : (
        <Card
          title="网盘账号"
          description="管理 115 授权、配额与事件同步"
          actions={
            <div className="flex flex-wrap gap-2"><ButtonLink href="#/settings">设置 App ID</ButtonLink><Button onClick={() => setModal(true)}>添加 115 账号</Button></div>
          }
        >
          <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
            {list.map((a) => (
              <article key={a.id} aria-label={`账号 ${a.name}`} className="min-w-0 space-y-4 rounded-xl border border-line bg-canvas p-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <a className="min-w-0 wrap-anywhere text-base font-semibold text-accent hover:underline" href={href(`accounts/${a.id}`)}>{a.name}</a>
                  <Badge tone={accountTones[a.status as keyof typeof accountTones] || "neutral"}>{accountStatuses[a.status] ?? a.status}</Badge>
                </div>
                <div className="space-y-2 border-t border-line pt-3">
                  <small className={`block text-xs ${expiryTone(a.refresh_token_expires_at)}`}>OpenAPI 授权 {expiry(a.refresh_token_expires_at)}</small>
                  <div className="flex flex-wrap justify-between gap-2 text-xs text-muted">
                    <span>事件同步{a.events?.enabled ? "已启用" : "未启用"}</span>
                    <span>Vane 接口请求（次/分钟）{a.quota_state.window_snapshot?.windows?.minute || 0} / {a.limits.qpm}</span>
                  </div>
                  <Progress max={a.limits.qpm} value={a.quota_state.window_snapshot?.windows?.minute || 0} />
                  <div className="flex flex-wrap gap-1">
                    <ButtonLink href={href(`accounts/${a.id}/overview`)}>概览</ButtonLink>
                    <ButtonLink href={href(`accounts/${a.id}/offline`)}>云下载</ButtonLink>
                    <ButtonLink href={href(`accounts/${a.id}/auth`)}>授权</ButtonLink>
                    <ButtonLink href={href(`accounts/${a.id}/settings`)}>设置</ButtonLink>
                  </div>
                </div>
              </article>
            ))}
          </div>
          {!list.length && (
            <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
              尚未添加网盘账号
            </p>
          )}
        </Card>
      )}
      {modal && (
        <Modal
          title={account ? "重新扫码授权" : "添加 115 账号"}
          onClose={() => { if (!authSaving) setModal(false); }}
        >
          <Field className="mb-4">授权方式<Select aria-label="授权方式" value={authMode} disabled={authSaving} onChange={(e) => setAuthMode(e.target.value)}>
            <option value="combined">一次扫码：OpenAPI + 事件同步</option>
            <option value="openapi">仅 OpenAPI 授权</option>
          </Select></Field>
          {authMode === "combined" ? <CombinedAuthFlow account={account} call={call} act={act} onSaving={setAuthSaving} onCreated={() => setModal(false)} /> : <QrAuthFlow
            account={account}
            call={call}
            act={act}
            onCreated={() => setModal(false)}
          />}
        </Modal>
      )}
    </>
  );
}
