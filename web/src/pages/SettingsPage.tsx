import type { Call } from "../api";
import { useConsole } from "../lib/console";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { useDraftForm } from "../hooks/useDraftForm";
import { useAsyncAction } from "../hooks/useAsyncAction";
import { Card } from "../components/ui/Card";
import { Button, ButtonLink } from "../components/ui/Button";
import { Field, Input } from "../components/ui/FormControls";
import { confirmAction } from "../components/ui/ConfirmDialog";

export type Open115Settings = {
  app_id: string | null;
  startup_app_id: string | null;
  source: "database" | "startup" | "unconfigured";
};

export function SettingsPage() {
  const { call, seconds } = useConsole();
  const query = usePollingQuery<Open115Settings>(call, "/api/v1/settings/115", seconds);
  return <Card title="全局设置" description="统一配置所有 115 账号使用的开放平台应用">
    {query.error && <p role="alert" className="mb-4 text-warn">设置读取失败：{query.error}</p>}
    {query.data ? <Open115Editor value={query.data} call={call} reload={query.reload} /> : <p className="text-muted">正在读取设置…</p>}
  </Card>;
}

function Open115Editor({ value, call, reload }: { value: Open115Settings; call: Call; reload: () => Promise<unknown> }) {
  const draft = useDraftForm(value.app_id || "");
  const { act, busy } = useAsyncAction(reload);
  return <form className="max-w-2xl space-y-5" onSubmit={(e) => {
    e.preventDefault();
    void act(async () => {
      const id = draft.value.trim();
      if (!/^[0-9]+$/.test(id) || BigInt(id) < 1n || BigInt(id) > 18446744073709551615n)
        throw new Error("App ID 必须是有效的正整数");
      const saved = await call<Open115Settings>("/api/v1/settings/115", "PUT", { app_id: id });
      draft.reset(saved.app_id || "");
    }, "115 App ID 已保存，新扫码授权立即生效");
  }}>
    <Field>115 App ID
      <Input required inputMode="numeric" maxLength={20} autoComplete="off" value={draft.value} onChange={(e) => draft.set(e.target.value)} placeholder="填写已获批的 115 开放平台 App ID" />
    </Field>
    <p className="text-sm text-muted">当前来源：{value.source === "database" ? "面板保存" : value.source === "startup" ? "启动配置" : "尚未配置"}。面板保存的值优先于启动配置，并随数据库备份保存。</p>
    <p className="text-sm text-muted">修改只影响之后生成的二维码。已经开始的扫码会话和现有账号授权会继续使用原应用；如需切换已有账号，请重新扫码授权。</p>
    <div className="flex flex-wrap gap-3">
      <Button loading={busy}>保存 App ID</Button>
      {value.source === "database" && <Button type="button" variant="secondary" disabled={busy} onClick={() => void act(async () => {
        if (!await confirmAction(value.startup_app_id ? `恢复为启动配置中的 App ID ${value.startup_app_id}。` : "当前没有启动默认值，恢复后需重新配置 App ID 才能生成新二维码。")) return "";
        const saved = await call<Open115Settings>("/api/v1/settings/115", "DELETE");
        draft.reset(saved.app_id || "");
      }, "已恢复启动配置")}>恢复启动配置</Button>}
      <ButtonLink href="#/accounts">管理网盘账号</ButtonLink>
    </div>
  </form>;
}
