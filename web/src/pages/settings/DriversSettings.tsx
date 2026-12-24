import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import type { RegisteredDriver } from "../../api";
import { driverOf, open115 } from "../../lib/drivers";
import { href } from "../../lib/router";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { ButtonLink } from "../../components/ui/Button";
import {
  Open115AppIdInline,
  type Open115Settings,
} from "../../components/domain/Open115AppIdInline";
import { ArrowUpRight } from "lucide-react";

export function DriversSettings() {
  const { call, seconds } = useConsole();
  const catalog = usePollingQuery<RegisteredDriver[]>(call, "/api/v1/drivers");
  const registered = catalog.data?.find(d => d.driver_kind === open115.id);
  const driver115 = driverOf(registered);
  const app115 = usePollingQuery<Open115Settings>(
    call,
    driver115.capabilities.deviceLogin ? "/api/v1/settings/115" : null,
    seconds,
  );
  if (catalog.error) return <p role="alert">无法读取驱动列表，请刷新重试。</p>;
  if (!catalog.data) return <p role="status">正在读取存储驱动…</p>;
  if (!driver115.capabilities.deviceLogin) return <p>暂无可配置的扫码登录驱动。</p>;
  const configured = !!app115.data?.app_id;

  return (
    <div className="space-y-5">
      <Card
        title="存储驱动配置"
        description="所有 115 账号共用一个 App ID。保存后，回到「网盘账号」添加账号并扫码登录。"
        actions={
          <ButtonLink variant="secondary" size="sm" href={href("storage/sources")}>
            管理网盘账号
            <ArrowUpRight size={13} />
          </ButtonLink>
        }
      >
        {app115.error && (
          <p
            role="alert"
            className="mb-4 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn"
          >
            115 驱动配置读取失败：{app115.error}
          </p>
        )}

        <div className="space-y-4">
          <section
            aria-label="115 OpenAPI 驱动"
            className="space-y-4 rounded-xl border border-line bg-subtle/20 p-4"
          >
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="flex min-w-0 items-start gap-3">
                <div
                  aria-hidden="true"
                  className="flex size-10 shrink-0 items-center justify-center rounded-xl border border-accent-line bg-accent-soft font-mono text-xs font-bold text-accent"
                >
                  {driver115.shortName}
                </div>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="text-sm font-semibold text-ink">
                      {driver115.name}
                    </h3>
                    <Badge tone={configured ? "good" : "warn"} dot>
                      {app115.data
                        ? configured
                          ? "驱动已就绪"
                          : "需配置 App ID"
                        : "读取中"}
                    </Badge>
                  </div>
                  <p className="mt-1 text-xs leading-relaxed text-muted">
                    {open115.summary}
                  </p>
                </div>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
              <Badge tone="neutral">接入方式：{driver115.authLabel}</Badge>
              {driver115.capabilities.sync && <Badge tone="neutral">能力：目录同步 · 302 直链</Badge>}
              {driver115.capabilities.events && (
                <Badge tone="info">实时事件监听</Badge>
              )}
              {driver115.capabilities.offlineDownload && (
                <Badge tone="info">支持云下载</Badge>
              )}
            </div>

            <Open115AppIdInline
              value={app115.data}
              call={call}
              mode="full"
              onSaved={async () => {
                await app115.reload();
              }}
            />

            <p className="text-[11px] leading-relaxed text-muted">
              App ID 仅用于发起新的 115 扫码授权；更换 App ID 后在原有网盘账号中重新扫码即可无缝切换，不会影响既有任务和本地 .strm 文件。
            </p>
          </section>

        </div>
      </Card>
    </div>
  );
}
