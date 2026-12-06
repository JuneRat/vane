import { useState } from "react";
import type { Call } from "../../api";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import { Field, Input, Select, Textarea } from "../../components/ui/FormControls";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { date } from "../../lib/format";
import { RulePreview } from "../../components/RulePreview";
import { useRulePreview } from "../../hooks/useRulePreview";

type Source = "database" | "startup";
type Setting<T> = { source: Source; version: string | null; value: T };
type Format = "webhook" | "telegram" | "feishu" | "wecom" | "dingtalk" | "bark" | "gotify";
type Notification = { enabled: boolean; format: Format; url_configured: boolean; recipient_configured: boolean };
type Rule = { action: "redirect" | "origin"; clients: string[]; user_agents: string[]; user_ids: string[]; source_cidrs: string[] };
type Rewrite = { from_host: string; to_base: string };
type Retention = { days: number; count: number };
type TestReceipt = { success: boolean; message: string; http_status: number | null; settings_version: string | null; tested_at: string | null };
export type Policies = {
  revision: string;
  notifications: Setting<Notification>;
  playback_rules: Setting<Rule[]>;
  direct_link_rewrites: Setting<Rewrite[]>;
  retention: Setting<Retention>;
  effect: { core_applied: boolean; core_revision: string; proxies: { node_id: string; applied: boolean; last_seen_at: string | null }[] };
};
type Kind = "notifications" | "playback_rules" | "direct_link_rewrites" | "retention";
type Editor<T> = { value: Setting<T>; call: Call; reload: () => Promise<unknown> };
const endpoint = (kind: Kind) => `/api/v1/settings/policies/${kind}`;
const lines = (raw: string) => raw.split(/\r?\n/).map((value) => value.trim()).filter(Boolean);

function SourceNotice({ source }: { source: Source }) {
  return <p className="mb-4 text-sm text-muted">当前来源：<strong className="text-ink">{source === "database" ? "数据库配置" : "启动配置（含默认值）"}</strong>。保存后优先使用数据库配置；恢复静态配置后，使用当前加载的 TOML、环境变量、CLI 或默认值。</p>;
}

function Restore({ kind, source, version, busy, restore }: { kind: Kind; source: Source; version: string | null; busy: boolean; restore: (fn: () => Promise<unknown>, message: string) => Promise<void> }) {
  const { call } = useConsole();
  if (source !== "database") return null;
  return <Button type="button" variant="secondary" disabled={busy} onClick={() => void restore(async () => {
    if (!await confirmAction("恢复静态配置将删除这组数据库覆盖，并立即使用当前加载的启动配置。请先核对本机配置中的原值。")) return "";
    return call<Policies>(endpoint(kind), "DELETE", { expected_version: version });
  }, "已恢复静态配置")}>恢复静态配置</Button>;
}

export function PolicySettings() {
  const { call, seconds } = useConsole();
  const query = usePollingQuery<Policies>(call, "/api/v1/settings/policies", seconds);
  const value = query.data;
  return <div className="space-y-5">
    <Card title="日常策略" description="通知、播放与历史保留分别保存，数据库配置随备份恢复">
      {query.error && <p role="alert" className="mb-3 text-warn">策略读取失败，当前显示可能已过期：{query.error}</p>}
      {!value ? <p className="text-muted">正在读取策略…</p> : <div className="space-y-3">
        <div className="flex flex-wrap items-center gap-3"><Badge tone={value.effect.core_applied ? "good" : "warn"}>{value.effect.core_applied ? "本机已生效" : "本机等待生效"}</Badge><span className="text-sm text-muted">配置修订 {value.revision} · 本机修订 {value.effect.core_revision}</span></div>
        <p className="text-sm text-muted">代理在下一次轮询确认同步。{value.effect.proxies.length === 0 ? "当前没有活跃的独立代理上报。" : "以下状态来自代理已应用快照的确认。"}</p>
        {value.effect.proxies.map((node) => <p key={node.node_id} className="flex flex-wrap items-center gap-2 text-sm"><span className="min-w-0 wrap-anywhere">{node.node_id}</span><Badge tone={node.applied ? "good" : "warn"}>{node.applied ? "已确认同步" : "等待代理确认"}</Badge></p>)}
      </div>}
      <Button type="button" variant="secondary" className="mt-4" onClick={() => void query.reload()}>重新读取策略</Button>
    </Card>
    {value && <>
      <Notifications value={value.notifications} call={call} reload={query.reload} />
      <PlaybackRules value={value.playback_rules} call={call} reload={query.reload} />
      <Rewrites value={value.direct_link_rewrites} call={call} reload={query.reload} />
      <HistoryRetention value={value.retention} call={call} reload={query.reload} />
    </>}
  </div>;
}

function Notifications({ value, call, reload }: Editor<Notification>) {
  const draft = useDraftForm({ ...value.value, version: value.version, url: "", recipient: "", clear_url: false, clear_recipient: false });
  const { act, busy } = useAsyncAction(reload);
  const [result, setResult] = useState<TestReceipt | null>(null);
  const current = draft.value;
  const update = (changes: Partial<typeof current>) => { setResult(null); draft.set({ ...current, ...changes }); };
  const reset = (saved: Policies) => {
    draft.reset({ ...saved.notifications.value, version: saved.notifications.version, url: "", recipient: "", clear_url: false, clear_recipient: false });
    setResult(null);
  };
  return <Card title="通知设置" description="接收地址与收件人加密保存，页面只显示是否已配置">
    <SourceNotice source={value.source} />
    <form className="max-w-3xl space-y-4" onSubmit={(event) => { event.preventDefault(); void act(async () => {
      const raw: Record<string, unknown> = { enabled: current.enabled, format: current.format };
      if (current.clear_url) raw.url = null; else if (current.url.trim()) raw.url = current.url.trim();
      if (current.clear_recipient) raw.recipient = null; else if (current.recipient.trim()) raw.recipient = current.recipient.trim();
      reset(await call<Policies>(endpoint("notifications"), "PUT", { expected_version: current.version, value: raw }));
    }, "通知设置已保存，请查看生效状态"); }}>
      <Field inline><Input type="checkbox" disabled={busy} checked={current.enabled} onChange={(event) => update({ enabled: event.target.checked })} /> 启用运维通知</Field>
      <Field>通知格式<Select aria-label="通知格式" disabled={busy} value={current.format} onChange={(event) => update({ format: event.target.value as Format })}>
        {([['webhook', '通用 Webhook'], ['telegram', 'Telegram'], ['feishu', '飞书'], ['wecom', '企业微信'], ['dingtalk', '钉钉'], ['bark', 'Bark'], ['gotify', 'Gotify']] as const).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
      </Select></Field>
      <Field>通知接收地址<Input type="password" autoComplete="off" maxLength={8192} value={current.url} disabled={busy || current.clear_url} onChange={(event) => update({ url: event.target.value })} placeholder={current.url_configured ? "已配置，留空保留；输入新地址可替换" : "填写完整 HTTP(S) 接收地址"} /></Field>
      {current.url_configured && <Field inline><Input type="checkbox" disabled={busy} checked={current.clear_url} onChange={(event) => update({ clear_url: event.target.checked, url: "" })} /> 清除已保存接收地址</Field>}
      <Field>通知收件人<Input type="password" autoComplete="off" maxLength={1024} value={current.recipient} disabled={busy || current.clear_recipient} onChange={(event) => update({ recipient: event.target.value })} placeholder={current.recipient_configured ? "已配置，留空保留" : "Telegram chat_id 或 Bark device_key"} /></Field>
      {current.recipient_configured && <Field inline><Input type="checkbox" disabled={busy} checked={current.clear_recipient} onChange={(event) => update({ clear_recipient: event.target.checked, recipient: "" })} /> 清除已保存收件人</Field>}
      <p className="text-sm text-muted">Telegram 启用时必须填写 chat_id；其他格式按接收器要求配置。测试只发送一次，不改变业务告警的发送记录。请先保存修改，再测试已保存配置。</p>
      <div className="flex flex-wrap gap-3">
        <Button loading={busy}>保存通知设置</Button>
        <Button type="button" variant="secondary" disabled={busy || draft.dirty || !current.enabled} onClick={() => void act(async () => {
          const result = await call<TestReceipt>("/api/v1/settings/notifications/test", "POST", { expected_version: current.version });
          setResult(result);
          if (!result.success) throw new Error(result.message);
          return result.message;
        }, "通知测试已完成")}>测试已保存的通知</Button>
        <Restore kind="notifications" source={value.source} version={value.version} busy={busy} restore={async (fn, message) => act(async () => { const saved = await fn(); if (saved) reset(saved as Policies); return typeof saved === "string" ? saved : undefined; }, message)} />
      </div>
      {result && <div className="space-y-1"><p role="status" className={result.success ? "text-good" : "text-warn"}>{result.message}{result.http_status !== null ? `（HTTP ${result.http_status}）` : ""}</p><p className="text-sm text-muted">测试时间：{date(result.tested_at)}。{result.settings_version !== value.version && "该测试使用的设置已经更新，请重新测试。"}</p></div>}
    </form>
  </Card>;
}

type RuleDraft = { action: Rule["action"]; clients: string; user_agents: string; user_ids: string; source_cidrs: string };
const ruleDraft = (rule: Rule): RuleDraft => ({ action: rule.action, clients: rule.clients.join("\n"), user_agents: rule.user_agents.join("\n"), user_ids: rule.user_ids.join("\n"), source_cidrs: rule.source_cidrs.join("\n") });
const ruleValues = (rules: RuleDraft[]): Rule[] => rules.map((rule) => ({ action: rule.action, clients: lines(rule.clients), user_agents: lines(rule.user_agents), user_ids: lines(rule.user_ids), source_cidrs: lines(rule.source_cidrs) }));

function PlaybackPreview({ rules, call }: { rules: RuleDraft[]; call: Call }) {
  const [sample, setSample] = useState({ client: "", user_agent: "", user_id: "", source_ip: "" });
  const preview = useRulePreview<{ action: Rule["action"]; matched_rule_index: number | null }>(call, "/api/v1/previews/playback-rules", { rules, sample });
  return <RulePreview title="试跑播放规则" description="使用当前未保存的规则，按顺序返回首条命中。以下为模拟条件，不验证播放权限、真实用户身份、转码回源或实际播放。" busy={preview.busy} error={preview.error} run={() => void preview.run(() => ({ rules: ruleValues(rules), sample: { ...sample, user_id: sample.user_id || null, source_ip: sample.source_ip.trim() || null } }))}>
    <div className="grid gap-4 md:grid-cols-2">
      {([['client', '模拟客户端名称', 256], ['user_agent', '模拟 UA', 4096], ['user_id', '模拟媒体用户 ID', 256], ['source_ip', '模拟来源 IP', 45]] as const).map(([key, label, maxLength]) => <Field key={key}>{label}<Input autoComplete="off" maxLength={maxLength} value={sample[key]} placeholder={key === "user_id" || key === "source_ip" ? "留空表示未提供" : ""} onChange={(event) => setSample({ ...sample, [key]: event.target.value })} /></Field>)}
    </div>
    {preview.result && <p role="status" className="wrap-anywhere text-sm text-ink"><strong>{preview.result.action === "origin" ? "透明回源" : "302 直链"}</strong>：{preview.result.matched_rule_index === null ? "未命中任何规则，使用默认直链" : `首条命中规则 ${preview.result.matched_rule_index + 1}，该规则的所有条件类别均满足`}</p>}
  </RulePreview>;
}

function PlaybackRules({ value, call, reload }: Editor<Rule[]>) {
  const draft = useDraftForm({ version: value.version, rules: value.value.map(ruleDraft) });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) => draft.reset({ version: saved.playback_rules.version, rules: saved.playback_rules.value.map(ruleDraft) });
  const update = (index: number, changes: Partial<RuleDraft>) => draft.set({ ...draft.value, rules: draft.value.rules.map((rule, i) => i === index ? { ...rule, ...changes } : rule) });
  const move = (index: number, offset: number) => { const rules = [...draft.value.rules]; [rules[index], rules[index + offset]] = [rules[index + offset], rules[index]]; draft.set({ ...draft.value, rules }); };
  return <Card title="播放规则" description="按顺序匹配，首条命中决定直链或回源；鉴权和任务隔离始终先执行">
    <SourceNotice source={value.source} />
    <form className="space-y-4" onSubmit={(event) => { event.preventDefault(); void act(async () => {
      const rules = ruleValues(draft.value.rules);
      reset(await call<Policies>(endpoint("playback_rules"), "PUT", { expected_version: draft.value.version, value: rules }));
    }, "播放规则已保存，请查看本机和代理生效状态"); }}>
      {draft.value.rules.length === 0 && <p className="text-sm text-muted">没有额外规则，托管 Direct Play 和下载默认使用 302 直链。</p>}
      {draft.value.rules.map((rule, index) => <fieldset disabled={busy} key={index} className="rounded-lg border border-line p-4">
        <legend className="px-2 font-semibold">规则 {index + 1}</legend>
        <div className="grid gap-4 md:grid-cols-2">
          <Field>规则 {index + 1} 播放方式<Select aria-label={`规则 ${index + 1} 播放方式`} value={rule.action} onChange={(event) => update(index, { action: event.target.value as Rule["action"] })}><option value="redirect">302 直链</option><option value="origin">透明回源</option></Select></Field>
          {([['clients', '客户端名称'], ['user_agents', 'UA 子串'], ['user_ids', '媒体用户 ID'], ['source_cidrs', '来源 CIDR']] as const).map(([key, label]) => <Field key={key}>规则 {index + 1} {label}（每行一项）<Textarea aria-label={`规则 ${index + 1} ${label}（每行一项）`} rows={2} value={rule[key]} onChange={(event) => update(index, { [key]: event.target.value })} /></Field>)}
        </div>
        <div className="mt-4 flex flex-wrap gap-2"><Button type="button" variant="secondary" disabled={busy || index === 0} onClick={() => move(index, -1)}>上移规则 {index + 1}</Button><Button type="button" variant="secondary" disabled={busy || index === draft.value.rules.length - 1} onClick={() => move(index, 1)}>下移规则 {index + 1}</Button><Button type="button" variant="secondary" disabled={busy} onClick={() => draft.set({ ...draft.value, rules: draft.value.rules.filter((_, i) => i !== index) })}>移除规则 {index + 1}</Button></div>
      </fieldset>)}
      <p className="text-sm text-muted">不同条件之间同时满足，同一条件多行任选其一。空条件匹配全部；未命中默认直链。用户 ID 由媒体服务器验证，UA 和客户端名称用于分流。最多 64 条规则，每类条件最多 64 项。</p>
      <PlaybackPreview rules={draft.value.rules} call={call} />
      <div className="flex flex-wrap gap-3"><Button type="button" variant="secondary" disabled={busy || draft.value.rules.length >= 64} onClick={() => draft.set({ ...draft.value, rules: [...draft.value.rules, { action: "redirect", clients: "", user_agents: "", user_ids: "", source_cidrs: "" }] })}>添加播放规则</Button><Button loading={busy}>保存播放规则</Button><Restore kind="playback_rules" source={value.source} version={value.version} busy={busy} restore={async (fn, message) => act(async () => { const saved = await fn(); if (saved) reset(saved as Policies); return typeof saved === "string" ? saved : undefined; }, message)} /></div>
    </form>
  </Card>;
}

function Rewrites({ value, call, reload }: Editor<Rewrite[]>) {
  const draft = useDraftForm({ version: value.version, rules: value.value });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) => draft.reset({ version: saved.direct_link_rewrites.version, rules: saved.direct_link_rewrites.value });
  return <Card title="直链改写" description="精确匹配 CDN 域名，保留原签名路径、查询串和客户端 UA">
    <SourceNotice source={value.source} />
    <form className="space-y-4" onSubmit={(event) => { event.preventDefault(); void act(async () => {
      reset(await call<Policies>(endpoint("direct_link_rewrites"), "PUT", { expected_version: draft.value.version, value: draft.value.rules.map((rule) => ({ from_host: rule.from_host.trim(), to_base: rule.to_base.trim() })) }));
    }, "直链改写已保存，请查看本机和代理生效状态"); }}>
      {draft.value.rules.length === 0 && <p className="text-sm text-muted">当前保留网盘返回的原始直链地址。</p>}
      {draft.value.rules.map((rule, index) => <fieldset disabled={busy} key={index} className="rounded-lg border border-line p-4"><legend className="px-2 font-semibold">改写 {index + 1}</legend><div className="grid gap-4 md:grid-cols-2">
        <Field>改写 {index + 1} 源域名<Input required value={rule.from_host} maxLength={255} onChange={(event) => draft.set({ ...draft.value, rules: draft.value.rules.map((old, i) => i === index ? { ...old, from_host: event.target.value } : old) })} placeholder="cdn.example" /></Field>
        <Field>改写 {index + 1} 目标地址<Input required type="url" value={rule.to_base} maxLength={8192} onChange={(event) => draft.set({ ...draft.value, rules: draft.value.rules.map((old, i) => i === index ? { ...old, to_base: event.target.value } : old) })} placeholder="https://relay.example/115" /></Field>
      </div><Button className="mt-4" type="button" variant="secondary" disabled={busy} onClick={() => draft.set({ ...draft.value, rules: draft.value.rules.filter((_, i) => i !== index) })}>移除改写 {index + 1}</Button></fieldset>)}
      <p className="text-sm text-muted">目标只能是 HTTP(S) 地址，可带路径前缀，不能带用户名、密码、查询串或 fragment。域名替换仍受网盘出口限制；最多 32 条，源域名不能重复。</p>
      <div className="flex flex-wrap gap-3"><Button type="button" variant="secondary" disabled={busy || draft.value.rules.length >= 32} onClick={() => draft.set({ ...draft.value, rules: [...draft.value.rules, { from_host: "", to_base: "" }] })}>添加直链改写</Button><Button loading={busy}>保存直链改写</Button><Restore kind="direct_link_rewrites" source={value.source} version={value.version} busy={busy} restore={async (fn, message) => act(async () => { const saved = await fn(); if (saved) reset(saved as Policies); return typeof saved === "string" ? saved : undefined; }, message)} /></div>
    </form>
  </Card>;
}

function HistoryRetention({ value, call, reload }: Editor<Retention>) {
  const draft = useDraftForm({ version: value.version, days: String(value.value.days), count: String(value.value.count) });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) => draft.reset({ version: saved.retention.version, days: String(saved.retention.value.days), count: String(saved.retention.value.count) });
  return <Card title="历史保留" description="仅清理符合条件的终态同步运行记录，文件和运行中的任务保持原有处理">
    <SourceNotice source={value.source} />
    <form className="max-w-3xl space-y-4" onSubmit={(event) => { event.preventDefault(); void act(async () => {
      const days = Number(draft.value.days), count = Number(draft.value.count);
      if (!/^\d+$/.test(draft.value.days) || !/^\d+$/.test(draft.value.count) || !Number.isInteger(days) || days > 36500 || !Number.isInteger(count) || count > 10000000) throw new Error("保留天数须为 0–36500，条数须为 0–10000000 的整数");
      if ((days > 0 || count > 0) && !await confirmAction("启用或修改历史保留后，符合条件的旧终态运行记录会被清理。请确认已完成所需审计或备份。")) return "";
      reset(await call<Policies>(endpoint("retention"), "PUT", { expected_version: draft.value.version, value: { days, count } }));
    }, "历史保留已保存，后续清理周期生效"); }}>
      <Field>运行记录保留天数<Input disabled={busy} required type="number" min={0} max={36500} step={1} value={draft.value.days} onChange={(event) => draft.set({ ...draft.value, days: event.target.value })} /></Field>
      <Field>每任务保留运行条数<Input disabled={busy} required type="number" min={0} max={10000000} step={1} value={draft.value.count} onChange={(event) => draft.set({ ...draft.value, count: event.target.value })} /></Field>
      <p className="text-sm text-muted">0 表示关闭该限制。天数与条数独立生效；保留被待审批删除引用的运行和尚未结束的运行。播放日志采用独立的有界缓存。</p>
      <div className="flex flex-wrap gap-3"><Button loading={busy}>保存历史保留</Button><Restore kind="retention" source={value.source} version={value.version} busy={busy} restore={async (fn, message) => act(async () => { const saved = await fn(); if (saved) reset(saved as Policies); return typeof saved === "string" ? saved : undefined; }, message)} /></div>
    </form>
  </Card>;
}
