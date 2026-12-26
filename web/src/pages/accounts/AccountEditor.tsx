import { QuotaFields } from "../../components/domain/QuotaFields";
import {
  Input,
  Select,
  FieldGrid,
  Field,
} from "../../components/ui/FormControls";
import { StickySaveBar } from "../../components/ui/StickySaveBar";
import { numberDraft, numberValue } from "../../lib/forms";
import type { Account, Task } from "../../api";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { navigate } from "../../lib/router";
import { base, type Action, type Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";

type Props = { call: Call; act: Action; onCreated?: () => void };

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
    <div className="space-y-5">
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          void act(async () => {
            const initial = draft.baseline;
            const patch: Record<string, string | number> = {};
            if (v.name.trim() !== initial.name) patch.name = v.name.trim();
            if (v.ip_scope !== initial.ip_scope) patch.ip_scope = v.ip_scope;
            for (const [key, value] of Object.entries(v.limits)) {
              const number = numberValue(value);
              if (number !== Number(initial.limits[key])) patch[key] = number;
            }
            if (Object.keys(patch).length === 0) {
              draft.reset(snapshot);
              return;
            }
            const saved = await call<Account>(
              `${base}/accounts/${account.id}`,
              "PATCH",
              patch,
            );
            draft.reset({
              name: saved.name,
              ip_scope: saved.ip_scope,
              limits: numberDraft(saved.limits),
            });
          }, "账号设置已保存");
        }}
      >
        <Card title="基础与配额设置">
          <div className="space-y-4">
            <FieldGrid>
              <Field>
                <span>账号名称</span>
                <Input
                  required
                  maxLength={128}
                  value={v.name}
                  onChange={(e) => draft.set({ ...v, name: e.target.value })}
                />
              </Field>
            </FieldGrid>

            <details
              className="rounded-xl border border-line bg-subtle/30 p-3.5"
              onInvalidCapture={(e) => {
                e.currentTarget.open = true;
              }}
            >
              <summary className="cursor-pointer text-xs font-semibold text-ink">
                缓存隔离、配额与冷却参数
              </summary>
              <p className="mt-1.5 mb-3 text-xs text-muted">
                建议保持默认参数；仅在持续触发 429 限流时按实际用量调优。
              </p>
              <FieldGrid>
              <Field>
                <span>缓存 IP 作用域</span>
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
              <QuotaFields values={v.limits} onChange={limits => draft.set({ ...v, limits })} />
              </FieldGrid>
            </details>

            <div className="flex justify-end">
              <Button loading={busy} disabled={!draft.dirty}>
                保存设置
              </Button>
            </div>
          </div>
        </Card>
        <StickySaveBar
          dirty={draft.dirty}
          busy={busy}
          onReset={() => draft.reset(snapshot)}
          saveLabel="保存设置"
        />
      </form>

      <Card
        title="危险操作"
        description="停用或移除该网盘账号；不会删除网盘或本地已生成文件"
      >
        <div className="flex flex-wrap items-center gap-2.5">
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
                navigate("storage/sources");
              }, "账号已删除");
            }}
          >
            删除账号
          </Button>
        </div>
        {owned.length > 0 && (
          <p className="mt-2.5 text-xs text-muted">
            删除前需先移除其关联的 {owned.length} 个同步任务：
            {owned.map((t) => t.name).join("、")}。
          </p>
        )}
      </Card>
    </div>
  );
}
