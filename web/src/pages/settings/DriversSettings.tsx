import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { DRIVERS } from "../../lib/drivers";
import { href } from "../../lib/router";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { ButtonLink } from "../../components/ui/Button";
import {
  Open115AppIdInline,
  type Open115Settings,
} from "../../components/domain/Open115AppIdInline";
import { ArrowUpRight, HardDrive } from "lucide-react";

export function DriversSettings() {
  const { call, seconds } = useConsole();
  const app115 = usePollingQuery<Open115Settings>(
    call,
    "/api/v1/settings/115",
    seconds,
  );
  const driver115 = DRIVERS[0];
  const configured = !!app115.data?.app_id;

  return (
    <div className="space-y-5">
      <Card
        title="存储驱动配置"
        description="驱动定义 Vane 支持的网盘后端及应用级全局凭据；驱动就绪后，可在「存储源」中添加一个或多个具体登录实例。"
        actions={
          <ButtonLink variant="secondary" size="sm" href={href("storage/sources")}>
            管理存储源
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
                    {driver115.summary}
                  </p>
                </div>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
              <Badge tone="neutral">接入方式：{driver115.authLabel}</Badge>
              <Badge tone="neutral">能力：目录同步 · 302 直链</Badge>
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
              App ID 仅用于发起新的 115 扫码授权；更换 App ID 后在原有存储源中重新扫码即可无缝切换，不会影响既有任务和本地 .strm 文件。
            </p>
          </section>

          <div className="flex items-start gap-2.5 rounded-xl border border-dashed border-line bg-subtle/15 px-3.5 py-3 text-xs text-muted">
            <HardDrive size={14} className="mt-0.5 shrink-0 text-muted" />
            <p className="leading-relaxed">
              当前版本内置 <strong className="font-medium text-secondary">115 OpenAPI</strong> 驱动。后续接入无需全局应用凭据的驱动（如地址 + Token 型 OpenList）或其他网盘开放平台驱动时，也将统一登记在此处并自动出现在「存储源」接入流程中。
            </p>
          </div>
        </div>
      </Card>
    </div>
  );
}
