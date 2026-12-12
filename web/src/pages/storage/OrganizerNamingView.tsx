import { useEffect, useState } from "react";
import { Button } from "../../components/ui/Button";
import { Field, Input } from "../../components/ui/FormControls";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import type { NamingEdit, OrganizerPlan } from "./organizer";
const issues: Record<string, string> = {
  unknown: "原名称信息不足，请手工命名", provider_unconfigured: "尚未配置 AI 接口", provider_auth: "AI 接口鉴权失败，请检查密钥",
  provider_rate_limit: "AI 接口限流，请稍后重试", provider_rejected: "AI 接口拒绝请求，请检查模型及结构化输出支持", provider_refused: "模型拒绝处理，请手工命名",
  transport_error: "AI 接口连接失败", incomplete_response: "AI 响应不完整", invalid_response: "AI 响应格式无效", invalid_result: "候选缺少原文依据或不满足命名方案",
  invalid_fields: "候选字段不满足模板要求", invalid_evidence: "候选引用了未知输入", missing_result: "AI 未返回完整目录组", group_limit: "目录组超过 15 个视频",
  batch_limit: "已达到本次三批上限，可重试剩余项", input_limit: "名称上下文超过本批限制", response_limit: "AI 响应超过大小限制",
  duplicate_id: "AI 返回了重复关联标识", unexpected_id: "AI 返回了未知关联标识",
};
export function OrganizerNamingView({ plan, busy, onNaming, onDirtyChange }: { plan: OrganizerPlan; busy: boolean; onNaming: (edits: NamingEdit[], retry: boolean) => Promise<void>; onDirtyChange: (dirty: boolean) => void }) {
  const [draft, setDraft] = useState<Record<string, NamingEdit>>({});
  const [error, setError] = useState("");
  const dirty = useUnsavedChanges(!!Object.keys(draft).length);
  useEffect(() => { onDirtyChange(!!Object.keys(draft).length); }, [draft, onDirtyChange]);
  const unavailable = busy || !!plan.execution || !!plan.superseded_by;
  const apply = async (retry: boolean) => { setError(""); try { await onNaming(Object.values(draft), retry); dirty.current = false; setDraft({}); } catch (e) { setError(e instanceof Error ? e.message : "命名修改失败"); } };
  return <div className="space-y-3 rounded-lg border border-line p-3" aria-label="命名候选编辑">
    <p className="text-sm font-medium text-ink">命名候选</p>
    {plan.superseded_by && <p className="text-xs text-warn">此计划已被修改替代，请读取最近计划。</p>}
    <p className="text-xs text-muted">修改后生成新预演，旧预演不能执行。同目录视频需使用一致的目标文件夹；字幕继续跟随原视频。</p>
    {plan.naming_groups?.map((group) => <section key={group.source_id} className="space-y-2">
      <p className="text-xs font-medium text-ink wrap-anywhere">{group.source_name}{plan.naming_issues?.[group.source_id] && ` · ${issues[plan.naming_issues[group.source_id]] || "AI 未完成，请重试或手工修改"}`}</p>
      {group.videos.map((video) => {
        const file = plan.items.flatMap((item) => item.files).find((f) => f.source.file_id === video.file_id);
        const candidate = plan.naming_candidates?.find((c) => c.file_id === video.file_id);
        const item = plan.items.find((i) => i.source.source_id === group.source_id);
        const value = draft[video.file_id] || { file_id: video.file_id, folder_name: candidate?.folder_name || item?.folder_name || "", file_stem: candidate?.file_stem || file?.target_name.replace(/\.[^.]+$/, "") || "" };
        const change = (patch: Partial<NamingEdit>) => setDraft((d) => ({ ...d, [video.file_id]: { ...value, ...patch } }));
        return <div key={video.file_id} className="space-y-1"><p className="text-xs text-secondary wrap-anywhere">{video.name} · {candidate?.origin === "manual" ? "人工修改（已锁定）" : candidate?.origin === "ai" ? "AI 候选" : "正则"}</p><div className="grid gap-2 md:grid-cols-2"><Field><span>目标文件夹</span><Input disabled={unavailable} aria-label={`目标文件夹 ${video.name}`} value={value.folder_name} onChange={(e) => change({ folder_name: e.target.value })} /></Field><Field><span>视频基名</span><Input disabled={unavailable} aria-label={`视频基名 ${video.name}`} value={value.file_stem} onChange={(e) => change({ file_stem: e.target.value })} /></Field></div>{candidate?.origin === "ai" && <p className="text-xs text-muted wrap-anywhere">{Object.entries(candidate.fields).filter(([, f]) => !!f.value).map(([name, f]) => `${name}: ${f.value}${f.evidence ? `（原文 ${f.evidence.quote}）` : ""}`).join("；")}</p>}</div>;
      })}
    </section>)}
    {error && <p role="alert" className="text-xs text-danger">{error}</p>}
    <div className="flex flex-wrap gap-2"><Button disabled={unavailable || !Object.keys(draft).length} onClick={() => void apply(false)}>保存为新预演</Button>{plan.ai_fallback_enabled && <Button variant="secondary" disabled={unavailable} onClick={() => void apply(true)}>重试 AI 命名失败项</Button>}</div>
  </div>;
}
