import type { Resources, ResourceUsage } from "./ResourceSettings";
import type { Call } from "../../api";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import { Field, FieldGrid, Input } from "../../components/ui/FormControls";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { RefreshCw } from "lucide-react";

type Source = "database" | "startup";
type Setting<T> = { source: Source; version: string | null; value: T };
export type Format =
  | "webhook"
  | "telegram"
  | "feishu"
  | "wecom"
  | "dingtalk"
  | "bark"
  | "gotify";
export type Notification = {
  enabled: boolean;
  format: Format;
  url_configured: boolean;
  recipient_configured: boolean;
  notify_sync_completed?: boolean;
  notify_organizer_completed?: boolean;
};
export type Rule = {
  action: "redirect" | "origin";
  clients: string[];
  user_agents: string[];
  user_ids: string[];
  source_cidrs: string[];
};
export type Rewrite = { from_host: string; to_base: string };
type Retention = { days: number; count: number };
export type TestReceipt = {
  success: boolean;
  message: string;
  http_status: number | null;
  settings_version: string | null;
  tested_at: string | null;
};

export type Policies = {
  revision: string;
  notifications: Setting<Notification>;
  playback_rules: Setting<Rule[]>;
  direct_link_rewrites: Setting<Rewrite[]>;
  retention: Setting<Retention>;
  resources: Setting<Resources>;
  resource_usage: ResourceUsage;
  organizer_backlog: { used: number; limit: number };
  effect: {
    core_applied: boolean;
    core_revision: string;
  };
};

type Kind =
  | "notifications"
  | "playback_rules"
  | "direct_link_rewrites"
  | "retention";
export type Editor<T> = {
  value: Setting<T>;
  call: Call;
  reload: () => Promise<unknown>;
};

export const endpoint = (kind: Kind) => `/api/v1/settings/policies/${kind}`;
export const lines = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((value) => value.trim())
    .filter(Boolean);

export function SourceBadge({ source }: { source: Source }) {
  return (
    <Badge tone={source === "database" ? "accent" : "neutral"}>
      {source === "database" ? "数据库覆盖" : "启动配置"}
    </Badge>
  );
}

export function Restore({
  kind,
  source,
  version,
  busy,
  restore,
}: {
  kind: Kind;
  source: Source;
  version: string | null;
  busy: boolean;
  restore: (fn: () => Promise<unknown>, message: string) => Promise<void>;
}) {
  const { call } = useConsole();
  if (source !== "database") return null;
  return (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      disabled={busy}
      onClick={() =>
        void restore(async () => {
          if (
            !(await confirmAction(
              "恢复静态配置将删除这组数据库覆盖，并立即使用当前加载的启动配置。",
            ))
          )
            return "";
          return call<Policies>(endpoint(kind), "DELETE", {
            expected_version: version,
          });
        }, "已恢复静态配置")
      }
    >
      恢复静态配置
    </Button>
  );
}

export function PolicySyncBanner({
  value,
  error,
  onReload,
}: {
  value?: Policies;
  error?: string;
  onReload: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-line bg-surface px-4 py-3 text-xs shadow-panel">
      <div className="flex flex-wrap items-center gap-2.5">
        {value ? (
          <>
            <Badge tone={value.effect.core_applied ? "good" : "warn"} dot>
              {value.effect.core_applied ? "本机策略已生效" : "等待本机应用"}
            </Badge>
            <details className="min-w-0 text-muted">
              <summary className="cursor-pointer py-2">同步详情</summary>
              <p className="font-mono wrap-anywhere">
                修订 r{value.revision} · 本机 r{value.effect.core_revision}
              </p>
            </details>
          </>
        ) : (
          <span className="text-muted">正在读取策略状态…</span>
        )}
        {error && <span className="text-warn">读取失败：{error}</span>}
      </div>
      <Button type="button" variant="ghost" size="sm" onClick={onReload}>
        <RefreshCw size={12} />
        刷新策略
      </Button>
    </div>
  );
}

export function usePoliciesQuery() {
  const { call, seconds } = useConsole();
  const query = usePollingQuery<Policies>(
    call,
    "/api/v1/settings/policies",
    seconds,
  );
  return { ...query, call };
}

export function RetentionSection() {
  const { data: value, error, reload, call } = usePoliciesQuery();
  return (
    <div className="space-y-4">
      <PolicySyncBanner value={value} error={error} onReload={() => void reload()} />
      {value && (
        <HistoryRetention value={value.retention} call={call} reload={reload} />
      )}
    </div>
  );
}

function HistoryRetention({ value, call, reload }: Editor<Retention>) {
  const draft = useDraftForm({
    version: value.version,
    days: String(value.value.days),
    count: String(value.value.count),
  });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) =>
    draft.reset({
      version: saved.retention.version,
      days: String(saved.retention.value.days),
      count: String(saved.retention.value.count),
    });

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          运行历史保留策略
          <SourceBadge source={value.source} />
        </span>
      }
      description="自动清理超期终态运行记录（0 表示不限制）；托管文件、事件累计统计与待审批关联运行始终保留"
      actions={
        <Restore
          kind="retention"
          source={value.source}
          version={value.version}
          busy={busy}
          restore={async (fn, message) =>
            act(async () => {
              const saved = await fn();
              if (saved) reset(saved as Policies);
              return typeof saved === "string" ? saved : undefined;
            }, message)
          }
        />
      }
    >
      <form
        className="max-w-xl space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          void act(async () => {
            const days = Number(draft.value.days),
              count = Number(draft.value.count);
            if (
              !/^\d+$/.test(draft.value.days) ||
              !/^\d+$/.test(draft.value.count) ||
              !Number.isInteger(days) ||
              days > 36500 ||
              !Number.isInteger(count) ||
              count > 10000000
            )
              throw new Error("保留天数须为 0–36500，条数须为 0–10000000 的整数");
            if (
              (days > 0 || count > 0) &&
              !(await confirmAction(
                "启用或修改历史保留后，符合条件的旧终态运行记录会被清理。请确认已完成所需审计或备份。",
              ))
            )
              return "";
            reset(
              await call<Policies>(endpoint("retention"), "PUT", {
                expected_version: draft.value.version,
                value: { days, count },
              }),
            );
          }, "历史保留策略已保存");
        }}
      >
        <FieldGrid>
          <Field>
            <span>保留天数（0–36500，0 不限制）</span>
            <Input
              disabled={busy}
              required
              type="number"
              className="font-mono"
              min={0}
              max={36500}
              step={1}
              value={draft.value.days}
              onChange={(event) =>
                draft.set({ ...draft.value, days: event.target.value })
              }
            />
          </Field>
          <Field>
            <span>每任务保留条数（0–10000000，0 不限制）</span>
            <Input
              disabled={busy}
              required
              type="number"
              className="font-mono"
              min={0}
              max={10000000}
              step={1}
              value={draft.value.count}
              onChange={(event) =>
                draft.set({ ...draft.value, count: event.target.value })
              }
            />
          </Field>
        </FieldGrid>

        <div className="flex justify-end border-t border-line pt-3">
          <Button loading={busy} disabled={!draft.dirty}>
            保存历史保留
          </Button>
        </div>
      </form>
    </Card>
  );
}
