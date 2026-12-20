import type { Resources, ResourceUsage } from "./ResourceSettings";
import { useState } from "react";
import type { Call } from "../../api";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import {
  Field,
  FieldGrid,
  Input,
  PasswordInput,
  Select,
  Textarea,
  Switch,
  HelpTip,
} from "../../components/ui/FormControls";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { date } from "../../lib/format";
import { RulePreview } from "../../components/RulePreview";
import { useRulePreview } from "../../hooks/useRulePreview";
import { ArrowDown, ArrowUp, Plus, RefreshCw, Send, Trash2 } from "lucide-react";

type Source = "database" | "startup";
type Setting<T> = { source: Source; version: string | null; value: T };
type Format =
  | "webhook"
  | "telegram"
  | "feishu"
  | "wecom"
  | "dingtalk"
  | "bark"
  | "gotify";
type Notification = {
  enabled: boolean;
  format: Format;
  url_configured: boolean;
  recipient_configured: boolean;
  notify_sync_completed?: boolean;
  notify_organizer_completed?: boolean;
};
type Rule = {
  action: "redirect" | "origin";
  clients: string[];
  user_agents: string[];
  user_ids: string[];
  source_cidrs: string[];
};
type Rewrite = { from_host: string; to_base: string };
type Retention = { days: number; count: number };
type TestReceipt = {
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
    proxies: {
      node_id: string;
      applied: boolean;
      last_seen_at: string | null;
    }[];
  };
};

type Kind =
  | "notifications"
  | "playback_rules"
  | "direct_link_rewrites"
  | "retention";
type Editor<T> = {
  value: Setting<T>;
  call: Call;
  reload: () => Promise<unknown>;
};

const endpoint = (kind: Kind) => `/api/v1/settings/policies/${kind}`;
const lines = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((value) => value.trim())
    .filter(Boolean);

function SourceBadge({ source }: { source: Source }) {
  return (
    <Badge tone={source === "database" ? "accent" : "neutral"}>
      {source === "database" ? "数据库覆盖" : "启动配置"}
    </Badge>
  );
}

function Restore({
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
            {value.effect.proxies.filter(node => !node.applied).map(node => (
              <span key={node.node_id} className="wrap-anywhere text-warn">
                {node.node_id} 待确认
              </span>
            ))}
            <details className="min-w-0 text-muted">
              <summary className="cursor-pointer py-2">同步详情</summary>
              <p className="font-mono wrap-anywhere">
                修订 r{value.revision} · 本机 r{value.effect.core_revision}
              </p>
              {value.effect.proxies.filter(node => node.applied).map(node => (
                <p key={node.node_id} className="wrap-anywhere">{node.node_id} 已同步</p>
              ))}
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

export function NotificationsSection() {
  const { data: value, error, reload, call } = usePoliciesQuery();
  return (
    <div className="space-y-4">
      <PolicySyncBanner value={value} error={error} onReload={() => void reload()} />
      {value && (
        <Notifications value={value.notifications} call={call} reload={reload} />
      )}
    </div>
  );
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

export function PlaybackPoliciesSection() {
  const { data: value, error, reload, call } = usePoliciesQuery();
  return (
    <div className="space-y-5">
      <PolicySyncBanner value={value} error={error} onReload={() => void reload()} />
      {value && (
        <>
          <PlaybackRules value={value.playback_rules} call={call} reload={reload} />
          <Rewrites value={value.direct_link_rewrites} call={call} reload={reload} />
        </>
      )}
    </div>
  );
}

const notificationChannelMeta: Record<Format, { placeholder: string; hint: string }> = {
  webhook: {
    placeholder: "https://your-receiver.example/webhook",
    hint: "发送 JSON POST 请求，接收端返回 HTTP 2xx 即视为投递成功。",
  },
  telegram: {
    placeholder: "https://api.telegram.org/bot<TOKEN>/sendMessage",
    hint: "填写 Bot API 的完整 sendMessage 地址，并在右侧填写 Telegram 聊天 ID（群组 ID 可为负数）。",
  },
  feishu: {
    placeholder: "https://open.feishu.cn/open-apis/bot/v2/hook/<TOKEN>",
    hint: "填写飞书自定义群机器人的完整 Webhook 地址（无需填写收件人）。",
  },
  wecom: {
    placeholder: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=<KEY>",
    hint: "填写企业微信群机器人的完整 Webhook 地址（无需填写收件人）。",
  },
  dingtalk: {
    placeholder: "https://oapi.dingtalk.com/robot/send?access_token=<TOKEN>",
    hint: "填写钉钉自定义机器人的完整 Webhook 地址（无需填写收件人）。",
  },
  bark: {
    placeholder: "https://api.day.app/push",
    hint: "填写 Bark 的 /push 接口地址（官方或自建），并在右侧填写设备密钥 device_key。",
  },
  gotify: {
    placeholder: "https://gotify.example/message?token=<APP_TOKEN>",
    hint: "填写 Gotify 的 /message 地址并附带 token 查询参数（无需填写收件人）。",
  },
};

function Notifications({ value, call, reload }: Editor<Notification>) {
  const draft = useDraftForm({
    ...value.value,
    notify_sync_completed: Boolean(value.value.notify_sync_completed),
    notify_organizer_completed: Boolean(value.value.notify_organizer_completed),
    version: value.version,
    url: "",
    recipient: "",
    clear_url: false,
    clear_recipient: false,
  });
  const { act, busy } = useAsyncAction(reload);
  const [result, setResult] = useState<TestReceipt | null>(null);
  const current = draft.value;
  const recipientLabel = current.format === "telegram" ? "Telegram 聊天 ID"
    : current.format === "bark" ? "Bark 设备密钥" : null;
  const update = (changes: Partial<typeof current>) => {
    setResult(null);
    draft.set({ ...current, ...changes });
  };
  const reset = (saved: Policies) => {
    draft.reset({
      ...saved.notifications.value,
      notify_sync_completed: Boolean(saved.notifications.value.notify_sync_completed),
      notify_organizer_completed: Boolean(saved.notifications.value.notify_organizer_completed),
      version: saved.notifications.version,
      url: "",
      recipient: "",
      clear_url: false,
      clear_recipient: false,
    });
    setResult(null);
  };

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          通知与告警
          <SourceBadge source={value.source} />
        </span>
      }
      description="向接收端发送运维告警（凭据过期、事件缺口、整理待核对），并可按需开启入库完成与整理完成日常推送。接收地址和收件人加密保存，留空保留原值。"
      actions={
        <Restore
          kind="notifications"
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
        className="max-w-2xl space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          void act(async () => {
            const raw: Record<string, unknown> = {
              enabled: current.enabled,
              format: current.format,
              notify_sync_completed: Boolean(current.notify_sync_completed),
              notify_organizer_completed: Boolean(current.notify_organizer_completed),
            };
            if (current.clear_url) raw.url = null;
            else if (current.url.trim()) raw.url = current.url.trim();
            if (current.clear_recipient) raw.recipient = null;
            else if (recipientLabel && current.recipient.trim())
              raw.recipient = current.recipient.trim();
            reset(
              await call<Policies>(endpoint("notifications"), "PUT", {
                expected_version: current.version,
                value: raw,
              }),
            );
          }, "通知设置已保存");
        }}
      >
        <div className="space-y-3 rounded-xl border border-line bg-subtle/25 p-3.5">
          <Switch
            checked={current.enabled}
            disabled={busy}
            onChange={(enabled) => update({ enabled })}
            label="启用通知"
            description="在账号凭据即将过期、事件覆盖缺口、删除待审批或整理待核对时推送提醒"
          />
          <div className="space-y-2.5 border-t border-line/70 pt-3">
            <Switch
              checked={Boolean(current.notify_sync_completed)}
              disabled={busy || !current.enabled}
              onChange={(notify_sync_completed) => update({ notify_sync_completed })}
              label="入库完成通知"
              description="同步任务新增、更新或移动受管文件后推送汇总（无变化时不打扰）"
            />
            <Switch
              checked={Boolean(current.notify_organizer_completed)}
              disabled={busy || !current.enabled}
              onChange={(notify_organizer_completed) =>
                update({ notify_organizer_completed })
              }
              label="整理归档完成通知"
              description="115 收件箱整理执行全部成功后推送文件与目标目录汇总"
            />
          </div>
        </div>

        <Field>
          <span>通知格式</span>
          <Select
            aria-label="通知格式"
            disabled={busy}
            value={current.format}
            onChange={(event) => update({ format: event.target.value as Format })}
          >
            {(
              [
                ["webhook", "通用 Webhook (JSON)"],
                ["telegram", "Telegram Bot"],
                ["feishu", "飞书群机器人"],
                ["wecom", "企业微信群机器人"],
                ["dingtalk", "钉钉群机器人"],
                ["bark", "Bark 推送"],
                ["gotify", "Gotify"],
              ] as const
            ).map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </Select>
        </Field>

        <FieldGrid>
          <div className="space-y-2">
            <Field>
              <span>接收地址（加密存储）</span>
              <PasswordInput
                autoComplete="off"
                maxLength={8192}
                className="font-mono"
                value={current.url}
                disabled={busy || current.clear_url}
                onChange={(event) => update({ url: event.target.value })}
                placeholder={
                  current.url_configured
                    ? "已配置，留空保留原值"
                    : notificationChannelMeta[current.format].placeholder
                }
              />
            </Field>
            <p className="text-[11px] leading-relaxed text-muted wrap-anywhere">
              {notificationChannelMeta[current.format].hint}
            </p>
            {current.url_configured && (
              <Field inline>
                <Input
                  type="checkbox"
                  disabled={busy}
                  checked={current.clear_url}
                  onChange={(event) =>
                    update({ clear_url: event.target.checked, url: "" })
                  }
                />
                <span className="text-xs text-muted">清除已保存地址</span>
              </Field>
            )}
          </div>

          {(recipientLabel || current.recipient_configured) && <div className="space-y-2">
            {recipientLabel && <Field>
              <span>{recipientLabel}</span>
              <PasswordInput
                autoComplete="off"
                maxLength={1024}
                className="font-mono"
                value={current.recipient}
                disabled={busy || current.clear_recipient}
                onChange={(event) => update({ recipient: event.target.value })}
                placeholder={
                  current.recipient_configured
                    ? "已配置，留空保留原值"
                    : current.format === "telegram" ? "启用时必填，群组 ID 可为负数" : "填写 device_key"
                }
              />
            </Field>}
            {current.recipient_configured && (
              <Field inline>
                <Input
                  type="checkbox"
                  disabled={busy}
                  checked={current.clear_recipient}
                  onChange={(event) =>
                    update({
                      clear_recipient: event.target.checked,
                      recipient: "",
                    })
                  }
                />
                <span className="text-xs text-muted">清除已保存收件人</span>
              </Field>
            )}
          </div>}
        </FieldGrid>
        {!recipientLabel && current.recipient && (
          <p className="text-xs text-warn">此渠道不使用收件人。保存时会丢弃未提交的收件人输入。</p>
        )}

        <div className="flex flex-wrap items-center gap-2 border-t border-line pt-4">
          <Button loading={busy} disabled={!draft.dirty}>保存通知设置</Button>
          <Button
            type="button"
            variant="secondary"
            disabled={busy || draft.dirty || !current.enabled}
            onClick={() =>
              void act(async () => {
                const receipt = await call<TestReceipt>(
                  "/api/v1/settings/notifications/test",
                  "POST",
                  { expected_version: current.version },
                );
                setResult(receipt);
                if (!receipt.success) throw new Error(receipt.message);
                return receipt.message;
              }, "测试通知已发送")
            }
          >
            <Send size={13} />
            发送测试通知
          </Button>
          {draft.dirty ? (
            <span className="text-xs text-muted">有未保存修改，请先保存后再发送测试</span>
          ) : !current.enabled ? (
            <span className="text-xs text-muted">启用通知并保存后可发送测试</span>
          ) : null}
        </div>

        {result && (
          <div
            role="status"
            className={`rounded-lg border px-3.5 py-2.5 text-xs ${
              result.success
                ? "border-good-line bg-good-soft text-good"
                : "border-warn-line bg-warn-soft text-warn"
            }`}
          >
            <p className="font-medium">
              {result.message}
              {result.http_status !== null ? `（HTTP ${result.http_status}）` : ""}
            </p>
            <p className="mt-0.5 text-[11px] opacity-80">
              测试时间：{date(result.tested_at)}
              {result.settings_version !== value.version &&
                " · 设置已更新，建议重新测试"}
            </p>
          </div>
        )}
      </form>
    </Card>
  );
}

type RuleDraft = {
  action: Rule["action"];
  clients: string;
  user_agents: string;
  user_ids: string;
  source_cidrs: string;
};
const ruleDraft = (rule: Rule): RuleDraft => ({
  action: rule.action,
  clients: rule.clients.join("\n"),
  user_agents: rule.user_agents.join("\n"),
  user_ids: rule.user_ids.join("\n"),
  source_cidrs: rule.source_cidrs.join("\n"),
});
const ruleValues = (rules: RuleDraft[]): Rule[] =>
  rules.map((rule) => ({
    action: rule.action,
    clients: lines(rule.clients),
    user_agents: lines(rule.user_agents),
    user_ids: lines(rule.user_ids),
    source_cidrs: lines(rule.source_cidrs),
  }));

function ruleSummary(rule: RuleDraft) {
  const labels = [
    rule.clients.trim() && "客户端",
    rule.user_agents.trim() && "UA",
    rule.user_ids.trim() && "媒体用户",
    rule.source_cidrs.trim() && "来源网段",
  ].filter(Boolean);
  return labels.join("、");
}

function PlaybackPreview({ rules, call }: { rules: RuleDraft[]; call: Call }) {
  const [sample, setSample] = useState({
    client: "",
    user_agent: "",
    user_id: "",
    source_ip: "",
  });
  const preview = useRulePreview<{
    action: Rule["action"];
    matched_rule_index: number | null;
  }>(call, "/api/v1/previews/playback-rules", { rules, sample });

  return (
    <RulePreview
      title="试跑播放规则"
      description="按顺序匹配当前未保存草稿，返回首条命中的分流动作（不涉及鉴权与实际取链）。"
      busy={preview.busy}
      error={preview.error}
      run={() =>
        void preview.run(() => ({
          rules: ruleValues(rules),
          sample: {
            ...sample,
            user_id: sample.user_id || null,
            source_ip: sample.source_ip.trim() || null,
          },
        }))
      }
    >
      <FieldGrid>
        {(
          [
            ["client", "模拟客户端名称", 256, "如 Infuse / VidHub"],
            ["user_agent", "模拟 UA", 4096, "如 VidHub/3.1"],
            ["user_id", "模拟媒体用户 ID", 256, "留空表示未提供"],
            ["source_ip", "模拟来源 IP", 45, "如 192.168.1.20"],
          ] as const
        ).map(([key, label, maxLength, placeholder]) => (
          <Field key={key}>
            <span>{label}</span>
            <Input
              autoComplete="off"
              className="font-mono"
              maxLength={maxLength}
              value={sample[key]}
              placeholder={placeholder}
              onChange={(event) =>
                setSample({ ...sample, [key]: event.target.value })
              }
            />
          </Field>
        ))}
      </FieldGrid>
      {preview.result && (
        <div
          role="status"
          className="flex flex-wrap items-center gap-2 rounded-lg border border-line bg-surface px-3 py-2 text-xs"
        >
          <Badge tone={preview.result.action === "origin" ? "info" : "good"} dot>
            {preview.result.action === "origin" ? "透明回源" : "302 直链"}
          </Badge>
          <span className="text-ink">
            {preview.result.matched_rule_index === null
              ? "未命中任何规则，采用默认 302 直链"
              : `首条命中规则 #${preview.result.matched_rule_index + 1}`}
          </span>
        </div>
      )}
    </RulePreview>
  );
}

function PlaybackRules({ value, call, reload }: Editor<Rule[]>) {
  const draft = useDraftForm({
    version: value.version,
    rules: value.value.map(ruleDraft),
  });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) =>
    draft.reset({
      version: saved.playback_rules.version,
      rules: saved.playback_rules.value.map(ruleDraft),
    });
  const update = (index: number, changes: Partial<RuleDraft>) =>
    draft.set({
      ...draft.value,
      rules: draft.value.rules.map((rule, i) =>
        i === index ? { ...rule, ...changes } : rule,
      ),
    });
  const move = (index: number, offset: number) => {
    const rules = [...draft.value.rules];
    [rules[index], rules[index + offset]] = [rules[index + offset], rules[index]];
    draft.set({ ...draft.value, rules });
  };

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          播放分流规则
          <SourceBadge source={value.source} />
          <HelpTip text="自上而下首条命中生效。不同条件类别间 AND，同类别多行间 OR；空条件匹配全部，未命中默认 302 直链。双层鉴权始终先执行。" />
        </span>
      }
      description="从上到下使用第一条匹配规则。不同条件须同时满足，同类条件匹配任意一项即可。"
      actions={
        <div className="flex items-center gap-1.5">
          <Restore
            kind="playback_rules"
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
          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={busy || draft.value.rules.length >= 64}
            onClick={() =>
              draft.set({
                ...draft.value,
                rules: [
                  ...draft.value.rules,
                  {
                    action: "redirect",
                    clients: "",
                    user_agents: "",
                    user_ids: "",
                    source_cidrs: "",
                  },
                ],
              })
            }
          >
            <Plus size={12} />
            添加规则
          </Button>
        </div>
      }
    >
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          void act(async () => {
            const rules = ruleValues(draft.value.rules);
            reset(
              await call<Policies>(endpoint("playback_rules"), "PUT", {
                expected_version: draft.value.version,
                value: rules,
              }),
            );
          }, "播放规则已保存");
        }}
      >
        {draft.value.rules.length === 0 && (
          <p className="rounded-lg border border-line bg-subtle/40 px-3.5 py-3 text-xs text-muted">
            当前无额外分流规则：所有托管 Direct Play 和下载均默认发放单跳 302 直链。
          </p>
        )}

        {draft.value.rules.map((rule, index) => (
          <fieldset
            disabled={busy}
            key={index}
            className="space-y-3 rounded-xl border border-line bg-subtle/20 p-4"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="font-mono text-xs font-semibold text-ink">
                  规则 #{index + 1}
                </span>
                <Select
                  aria-label={`规则 ${index + 1} 播放方式`}
                  className="w-36"
                  value={rule.action}
                  onChange={(event) =>
                    update(index, {
                      action: event.target.value as Rule["action"],
                    })
                  }
                >
                  <option value="redirect">302 直链</option>
                  <option value="origin">透明回源</option>
                </Select>
              </div>
              <div className="flex items-center gap-1">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`上移规则 ${index + 1}`}
                  disabled={busy || index === 0}
                  onClick={() => move(index, -1)}
                >
                  <ArrowUp size={13} />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`下移规则 ${index + 1}`}
                  disabled={busy || index === draft.value.rules.length - 1}
                  onClick={() => move(index, 1)}
                >
                  <ArrowDown size={13} />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`移除规则 ${index + 1}`}
                  disabled={busy}
                  onClick={() =>
                    draft.set({
                      ...draft.value,
                      rules: draft.value.rules.filter((_, i) => i !== index),
                    })
                  }
                >
                  <Trash2 size={13} />
                </Button>
              </div>
            </div>

            {!ruleSummary(rule) && <p className="text-xs text-warn">
              匹配所有请求{index < draft.value.rules.length - 1 && "，后面的规则不会生效"}
            </p>}
            <details className="space-y-3">
              <summary className="cursor-pointer text-sm font-medium text-ink">
                匹配条件 · {ruleSummary(rule) || "设置条件"}
              </summary>
            <FieldGrid>
              {(
                [
                  ["clients", "客户端名称（每行一项）"],
                  ["user_agents", "UA 子串（每行一项）"],
                  ["user_ids", "媒体用户 ID（每行一项）"],
                  ["source_cidrs", "来源 CIDR（每行一项）"],
                ] as const
              ).map(([key, label]) => (
                <Field key={key}>
                  <span>{label}</span>
                  <Textarea
                    aria-label={`规则 ${index + 1} ${label}`}
                    rows={2}
                    className="min-h-[60px] font-mono text-xs"
                    value={rule[key]}
                    onChange={(event) =>
                      update(index, { [key]: event.target.value })
                    }
                  />
                </Field>
              ))}
            </FieldGrid>
            </details>
          </fieldset>
        ))}

        <details className="space-y-3">
          <summary className="cursor-pointer text-sm font-medium text-ink">模拟播放请求</summary>
          <PlaybackPreview rules={draft.value.rules} call={call} />
        </details>

        <div className="flex justify-end border-t border-line pt-3">
          <Button loading={busy} disabled={!draft.dirty}>
            保存播放规则
          </Button>
        </div>
      </form>
    </Card>
  );
}

function Rewrites({ value, call, reload }: Editor<Rewrite[]>) {
  const draft = useDraftForm({ version: value.version, rules: value.value });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) =>
    draft.reset({
      version: saved.direct_link_rewrites.version,
      rules: saved.direct_link_rewrites.value,
    });

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          直链域名改写
          <SourceBadge source={value.source} />
          <HelpTip text="精确匹配 115 返回的 CDN 域名，替换为你的反代 HTTP(S) 基址，同时保留签名路径、查询串和客户端 UA（最多 32 条）。" />
        </span>
      }
      description="适用于通过自建中转反代加速或统一直链出口"
      actions={
        <div className="flex items-center gap-1.5">
          <Restore
            kind="direct_link_rewrites"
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
          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={busy || draft.value.rules.length >= 32}
            onClick={() =>
              draft.set({
                ...draft.value,
                rules: [...draft.value.rules, { from_host: "", to_base: "" }],
              })
            }
          >
            <Plus size={12} />
            添加改写
          </Button>
        </div>
      }
    >
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          void act(async () => {
            reset(
              await call<Policies>(endpoint("direct_link_rewrites"), "PUT", {
                expected_version: draft.value.version,
                value: draft.value.rules.map((rule) => ({
                  from_host: rule.from_host.trim(),
                  to_base: rule.to_base.trim(),
                })),
              }),
            );
          }, "直链改写已保存");
        }}
      >
        {draft.value.rules.length === 0 && (
          <p className="rounded-lg border border-line bg-subtle/40 px-3.5 py-3 text-xs text-muted">
            当前保留 115 返回的原始直链地址。
          </p>
        )}

        {draft.value.rules.map((rule, index) => (
          <div
            key={index}
            className="grid grid-cols-1 items-end gap-2.5 rounded-xl border border-line bg-subtle/20 p-3.5 md:grid-cols-[1fr_1.4fr_auto]"
          >
            <Field>
              <span>源域名 #{index + 1}</span>
              <Input
                required
                className="font-mono"
                value={rule.from_host}
                maxLength={255}
                onChange={(event) =>
                  draft.set({
                    ...draft.value,
                    rules: draft.value.rules.map((old, i) =>
                      i === index ? { ...old, from_host: event.target.value } : old,
                    ),
                  })
                }
                placeholder="cdnfhnfile.115cdn.net"
              />
            </Field>
            <Field>
              <span>目标基址（HTTP/HTTPS）</span>
              <Input
                required
                type="url"
                className="font-mono"
                value={rule.to_base}
                maxLength={8192}
                onChange={(event) =>
                  draft.set({
                    ...draft.value,
                    rules: draft.value.rules.map((old, i) =>
                      i === index ? { ...old, to_base: event.target.value } : old,
                    ),
                  })
                }
                placeholder="https://relay.example/115"
              />
            </Field>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              aria-label={`移除改写 ${index + 1}`}
              disabled={busy}
              onClick={() =>
                draft.set({
                  ...draft.value,
                  rules: draft.value.rules.filter((_, i) => i !== index),
                })
              }
            >
              <Trash2 size={14} />
            </Button>
          </div>
        ))}

        <div className="flex justify-end border-t border-line pt-3">
          <Button loading={busy} disabled={!draft.dirty}>
            保存直链改写
          </Button>
        </div>
      </form>
    </Card>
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
