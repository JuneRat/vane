import { useState } from "react";
import type { Call } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { Button } from "../../components/ui/Button";
import { Drawer } from "../../components/ui/Drawer";
import { Field, Input, Select } from "../../components/ui/FormControls";
import { namingIssueMessage, type AiResponseMode, type NamingIssue } from "./organizer";
type Settings = { version: string | null; endpoint: string; model: string; response_mode: AiResponseMode; api_key_configured: boolean };
export type Provider = Settings & { slot: number; local: boolean; version: string };
type TestResult = { ok: boolean; response_mode: AiResponseMode; http_status: number | null; issue: NamingIssue | null };
export function OrganizerAiSettings({ call, onClose }: { call: Call; onClose: () => void }) {
  const query = usePollingQuery<Settings & { providers?: Provider[] }>(call, "/api/v1/settings/organizer-ai");
  const [slot, setSlot] = useState(1);
  const providers = query.data?.providers || [];
  const initial = providers.find(p => p.slot === slot) || (slot === 1 ? query.data : undefined)
    || { version: null, endpoint: "", model: "", response_mode: "json_schema" as const, api_key_configured: false };
  if (!query.data) return <Drawer title="AI 命名接口" onClose={onClose}>
    {query.error ? <p role="alert">{query.error}</p> : <p>正在读取接口配置…</p>}
  </Drawer>;
  return <SettingsForm key={slot} slot={slot} setSlot={setSlot} providers={providers} call={call} initial={initial} onClose={onClose} />;
}
function SettingsForm({ call, initial, onClose, slot, setSlot, providers }: { call: Call; initial: Settings; onClose: () => void; slot: number; setSlot: (slot: number) => void; providers: Provider[] }) {
  const [endpoint, setEndpoint] = useState(initial.endpoint);
  const [model, setModel] = useState(initial.model);
  const [key, setKey] = useState("");
  const [mode, setMode] = useState<AiResponseMode>(initial.response_mode);
  const [testResult, setTestResult] = useState<TestResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const dirty = useUnsavedChanges(endpoint !== initial.endpoint || model !== initial.model || mode !== initial.response_mode || !!key);
  const body = () => ({ slot, expected_version: initial.version, endpoint, model, response_mode: mode, api_key: key || null });
  const confirmDiscard = async () => !dirty.current || await confirmAction("放弃尚未保存的 AI 接口设置？");
  const cancel = async () => { if (!busy && await confirmDiscard()) onClose(); };
  return <Drawer title="AI 命名接口" onClose={cancel}>
    <form className="space-y-4" onSubmit={async (e) => { e.preventDefault(); if (busy) return; setBusy(true); setError(""); try { await call("/api/v1/settings/organizer-ai", "PUT", body()); setKey(""); dirty.current = false; onClose(); } catch (e) { setError(e instanceof Error ? e.message : "保存失败"); } finally { setBusy(false); } }}>
    <Field><span>服务编号</span><Select value={slot} disabled={busy} onChange={async e => {
      const next = Number(e.target.value);
      if (await confirmDiscard()) setSlot(next);
    }}>{Array.from({ length: 8 }, (_, i) => <option key={i} value={i+1}>服务 {i+1} · {providers.find(p => p.slot === i+1)?.model || "未配置"}</option>)}</Select></Field>
    {initial.version && <p className="text-xs text-warn">保存后，使用此服务的规则需要重新选择接口。更换地址时请重新输入密钥。</p>}
    <p className="text-xs text-muted">使用 Chat Completions 接口，按服务能力选择输出模式。保存配置不调用模型；密钥加密保存，页面不会回显。</p>
    <Field><span>完整接口地址</span><Input disabled={busy} required type="url" maxLength={2048} placeholder="https://服务地址/v1/chat/completions" value={endpoint} onChange={(e) => { setEndpoint(e.target.value); setTestResult(null); }} /></Field>
    <Field><span>模型名称</span><Input disabled={busy} required maxLength={128} value={model} onChange={(e) => { setModel(e.target.value); setTestResult(null); }} /></Field>
    <Field><span>输出模式</span><Select disabled={busy} value={mode} onChange={(e) => { setMode(e.target.value as AiResponseMode); setTestResult(null); }}><option value="json_schema">JSON Schema（严格结构）</option><option value="json_object">JSON Object（兼容模式）</option></Select></Field>
    <p className="text-xs text-muted">兼容模式只要求模型输出 JSON，Vane 仍严格校验字段和原文依据。不会自动切换模式或重试。</p>
    <Field><span>API Key</span><Input disabled={busy} type="password" autoComplete="new-password" required={!initial.api_key_configured} maxLength={8192} placeholder={initial.api_key_configured ? "已配置；留空保留原密钥" : "输入接口密钥"} value={key} onChange={(e) => { setKey(e.target.value); setTestResult(null); }} /></Field>
    <p className="text-xs text-muted">测试仅向当前接口发送一个固定合成名称，可能产生模型费用，不保存配置或访问网盘。</p>
    <Button type="button" variant="secondary" disabled={busy || !endpoint || !model || (!key && !initial.api_key_configured)} onClick={async (e) => {
      if (!e.currentTarget.form?.reportValidity() || busy) return;
      setBusy(true); setError(""); setTestResult(null);
      try { setTestResult(await call<TestResult>("/api/v1/settings/organizer-ai/test", "POST", body())); }
      catch (error) { setError(error instanceof Error ? error.message : "接口测试失败"); }
      finally { setBusy(false); }
    }}>测试 AI 接口</Button>
    {testResult && <p role="status" className={`text-xs ${testResult.ok ? "text-ink" : "text-danger"}`}>{testResult.ok ? `接口测试通过（HTTP ${testResult.http_status}），当前输出模式返回的命名结果已通过本地校验。` : namingIssueMessage(testResult.issue || {code:"invalid_response"})}</p>}
    {error && <p role="alert" className="text-xs text-danger">{error}</p>}
    <div className="flex flex-wrap gap-2"><Button loading={busy} type="submit">保存接口</Button><Button type="button" variant="secondary" disabled={busy} onClick={cancel}>取消</Button>{initial.version && <Button type="button" variant="danger" disabled={busy} onClick={async () => { setBusy(true); try { await call("/api/v1/settings/organizer-ai", "DELETE", { slot, expected_version: initial.version }); setKey(""); dirty.current = false; onClose(); } catch (e) { setError(e instanceof Error ? e.message : "移除失败"); } finally { setBusy(false); } }}>移除接口</Button>}</div>
    </form>
  </Drawer>;
}
