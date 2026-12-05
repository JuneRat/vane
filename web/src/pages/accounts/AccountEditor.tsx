import {
  Input,
  Select,
  FieldGrid,
  Field,
} from "../../components/ui/FormControls";
import { numberDraft, numberValues } from "../../lib/forms";
import type { Account, Task } from "../../api";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { navigate } from "../../lib/router";
import { base, type Action, type Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
type Props = { call: Call; act: Action; onCreated?: () => void };
const quotaFields: Record<
  string,
  { label: string; min: number; max: number; step: string }
> = {
  list_qps: {
    label: "目录列举速率（次/秒）",
    min: 0.001,
    max: 100,
    step: "any",
  },
  downurl_qps: {
    label: "取链速率（次/秒）",
    min: 0.001,
    max: 100,
    step: "any",
  },
  qpm: { label: "每分钟取链上限", min: 1, max: 4294967295, step: "1" },
  qph: { label: "每小时取链上限", min: 1, max: 4294967295, step: "1" },
  p0_reserve_ratio: {
    label: "播放保留比例（0.35–0.90）",
    min: 0.35,
    max: 0.9,
    step: "any",
  },
  p2_max_hour_utilization: {
    label: "后台小时配额使用上限（0–1）",
    min: 0.001,
    max: 1,
    step: "any",
  },
  sync_cooldown_secs: {
    label: "同步冷却（秒）",
    min: 1,
    max: 86400,
    step: "1",
  },
  playback_cooldown_secs: {
    label: "播放冷却（秒）",
    min: 1,
    max: 86400,
    step: "1",
  },
};
export function AccountEditor({
  account,
  tasks,
  call,
  act: after,
}: { account: Account; tasks: Task[] } & Props) {
  const snapshot = {
    name: account.name,
    ip_scope: account.ip_scope,
    limits: numberDraft(account.limits),
  };
  const draft = useDraftForm(snapshot);
  const v = draft.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const owned = tasks.filter((t) => t.account_id === account.id);
  return (
    <>
      <Card title="限流与设置">
        <form
          className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
          onSubmit={(e) => {
            e.preventDefault();
            void act(async () => {
              const saved = await call<Account>(
                `${base}/accounts/${account.id}`,
                "PATCH",
                {
                  name: v.name.trim(),
                  ip_scope: v.ip_scope,
                  ...numberValues(v.limits),
                },
              );
              draft.reset({
                name: saved.name,
                ip_scope: saved.ip_scope,
                limits: numberDraft(saved.limits),
              });
            }, "账号设置已保存");
          }}
        >
          <FieldGrid>
            <Field>
              账号名称
              <Input
                required
                maxLength={128}
                value={v.name}
                onChange={(e) => draft.set({ ...v, name: e.target.value })}
              />
            </Field>
            <Field>
              缓存 IP 作用域
              <Select
                aria-label="缓存 IP 作用域"
                value={v.ip_scope}
                onChange={(e) => draft.set({ ...v, ip_scope: e.target.value })}
              >
                <option value="GLOBAL">全局共享（GLOBAL）</option>
                <option value="IP_FAMILY">按 IPv4/IPv6 族隔离（IP_FAMILY）</option>
                <option value="CLIENT_IP">按客户端 IP 隔离（CLIENT_IP）</option>
              </Select>
            </Field>
          </FieldGrid>
          <details
            className="my-4 rounded-lg border border-line p-3"
            onInvalidCapture={(e) => { e.currentTarget.open = true; }}
          >
            <summary className="cursor-pointer text-sm font-semibold focus-visible:outline-2 focus-visible:outline-accent">高级配额与冷却参数</summary>
            <p className="mt-2 text-xs text-muted">建议保留默认参数；出现持续限流时再按实际使用量调整，并为播放请求保留配额。</p>
            <FieldGrid>
              {Object.entries(quotaFields).map(([key, f]) => (
                <Field key={key}>
                  {f.label}
                  <Input
                    required
                    type="number"
                    min={f.min}
                    max={f.max}
                    step={f.step}
                    value={v.limits[key] ?? ""}
                    onChange={(e) =>
                      draft.set({
                        ...v,
                        limits: { ...v.limits, [key]: e.target.value },
                      })
                    }
                  />
                </Field>
              ))}
            </FieldGrid>
          </details>
          <Button loading={busy}>保存设置</Button>
          {draft.dirty && (
            <small className="block font-normal wrap-anywhere text-xs text-muted">
              有未保存的修改
            </small>
          )}
        </form>
      </Card>
      <Card title="账号管理">
        <div className="my-3 flex flex-wrap items-center gap-2.5">
          {account.status !== "REAUTH_REQUIRED" && (
            <Button
              variant="secondary"
              disabled={busy}
              onClick={async () => {
                const disabled = account.status === "DISABLED";
                if (
                  !disabled &&
                  !(await confirmAction(
                    `停用账号「${account.name}」？该账号的同步与取链将不可用。`,
                  ))
                )
                  return;
                void act(
                  () =>
                    call(`${base}/accounts/${account.id}`, "PATCH", {
                      status: disabled ? "ACTIVE" : "DISABLED",
                    }),
                  disabled ? "账号已启用" : "账号已停用",
                );
              }}
            >
              {account.status === "DISABLED" ? "启用账号" : "停用账号"}
            </Button>
          )}
          <Button
            variant="danger"
            disabled={busy || owned.length > 0}
            onClick={async () => {
              if (
                !(await confirmAction(
                  `删除账号「${account.name}」及保存的授权凭据？再次使用需要扫码授权。`,
                ))
              )
                return;
              void act(async () => {
                await call(`${base}/accounts/${account.id}`, "DELETE");
                draft.reset(draft.value);
                navigate("accounts");
              }, "账号已删除");
            }}
          >
            删除账号
          </Button>
        </div>
        {owned.length > 0 && (
          <small className="block font-normal wrap-anywhere text-xs text-muted">
            删除账号前，请先删除其 {owned.length} 个同步任务：
            {owned.map((t) => t.name).join("、")}。
          </small>
        )}
      </Card>
    </>
  );
}
