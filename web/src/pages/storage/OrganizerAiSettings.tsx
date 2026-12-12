import { useState } from "react";
import type { Call } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useUnsavedChanges, confirmDiscard } from "../../hooks/useUnsavedChanges";
import { Button } from "../../components/ui/Button";
import { Drawer } from "../../components/ui/Drawer";
import { Field, Input } from "../../components/ui/FormControls";
type Settings = { version: string | null; endpoint: string; model: string; api_key_configured: boolean };
export function OrganizerAiSettings({ call, onClose }: { call: Call; onClose: () => void }) {
  const query = usePollingQuery<Settings>(call, "/api/v1/settings/organizer-ai");
  return <Drawer title="AI 命名接口" onClose={() => void confirmDiscard().then((ok) => { if (ok) onClose(); })}>{query.error && <p role="alert">{query.error}</p>}{query.data ? <SettingsForm key={query.data.version || "empty"} call={call} initial={query.data} onClose={onClose} /> : <p>正在读取接口配置…</p>}</Drawer>;
}
function SettingsForm({ call, initial, onClose }: { call: Call; initial: Settings; onClose: () => void }) {
  const [endpoint, setEndpoint] = useState(initial.endpoint);
  const [model, setModel] = useState(initial.model);
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const dirty = useUnsavedChanges(endpoint !== initial.endpoint || model !== initial.model || !!key);
  return <form className="space-y-4" onSubmit={async (e) => { e.preventDefault(); if (busy) return; setBusy(true); setError(""); try { await call("/api/v1/settings/organizer-ai", "PUT", { expected_version: initial.version, endpoint, model, api_key: key || null }); setKey(""); dirty.current = false; onClose(); } catch (e) { setError(e instanceof Error ? e.message : "保存失败"); } finally { setBusy(false); } }}>
    <p className="text-xs text-muted">使用支持 JSON Schema 结构化输出的 Chat Completions 接口。保存配置不发送测试请求；密钥加密保存，页面不会回显。</p>
    <Field><span>完整接口地址</span><Input required type="url" maxLength={2048} placeholder="https://服务地址/v1/chat/completions" value={endpoint} onChange={(e) => setEndpoint(e.target.value)} /></Field>
    <Field><span>模型名称</span><Input required maxLength={128} value={model} onChange={(e) => setModel(e.target.value)} /></Field>
    <Field><span>API Key</span><Input type="password" autoComplete="new-password" required={!initial.api_key_configured} maxLength={8192} placeholder={initial.api_key_configured ? "已配置；留空保留原密钥" : "输入接口密钥"} value={key} onChange={(e) => setKey(e.target.value)} /></Field>
    {error && <p role="alert" className="text-xs text-danger">{error}</p>}
    <div className="flex flex-wrap gap-2"><Button loading={busy} type="submit">保存接口</Button><Button type="button" variant="secondary" disabled={busy} onClick={() => void confirmDiscard().then((ok) => { if (ok) onClose(); })}>取消</Button>{initial.version && <Button type="button" variant="danger" disabled={busy} onClick={async () => { setBusy(true); try { await call("/api/v1/settings/organizer-ai", "DELETE", { expected_version: initial.version }); setKey(""); dirty.current = false; onClose(); } catch (e) { setError(e instanceof Error ? e.message : "移除失败"); } finally { setBusy(false); } }}>移除接口</Button>}</div>
  </form>;
}
