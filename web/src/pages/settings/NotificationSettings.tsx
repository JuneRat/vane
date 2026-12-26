import { useState } from "react";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Field, FieldGrid, Input, PasswordInput, Select, Switch } from "../../components/ui/FormControls";
import { date } from "../../lib/format";
import { Send } from "lucide-react";
import { type Policies, type Format, type Notification, type TestReceipt, type Editor, endpoint, SourceBadge, Restore, PolicySyncBanner, usePoliciesQuery } from "./PolicySettings";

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
