import { useEffect, useState } from "react";
import { Button } from "../../components/ui/Button";
import { Field, Input } from "../../components/ui/FormControls";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import type { NamingEdit, OrganizerPlan } from "./organizer";
import { namingIssueMessage } from "./organizer";
export function OrganizerNamingView({ plan, busy, onNaming, onDirtyChange }: { plan: OrganizerPlan; busy: boolean; onNaming: (edits: NamingEdit[], retry: boolean) => Promise<void>; onDirtyChange: (dirty: boolean) => void }) {
  const [draft, setDraft] = useState<Record<string, NamingEdit>>({});
  const [error, setError] = useState("");
  const dirty = useUnsavedChanges(!!Object.keys(draft).length);
  useEffect(() => { onDirtyChange(!!Object.keys(draft).length); }, [draft, onDirtyChange]);
  const unavailable = busy || !!plan.execution || !!plan.superseded_by;
  const apply = async (retry: boolean) => { setError(""); try { await onNaming(Object.values(draft), retry); dirty.current = false; setDraft({}); } catch (e) { setError(e instanceof Error ? e.message : "命名修改失败"); } };
  if (!plan.naming_groups?.length && !plan.ai_fallback_enabled) {
    return plan.superseded_by
      ? <p className="text-xs text-warn">此计划已被修改替代，请读取最近计划。</p>
      : null;
  }
  return <div className="space-y-3 rounded-lg border border-line p-3" aria-label="命名候选编辑">
    <p className="text-sm font-medium text-ink">命名候选</p>
    {plan.superseded_by && <p className="text-xs text-warn">此计划已被修改替代，请读取最近计划。</p>}
    <p className="text-xs text-muted">修改后生成新预演，旧预演不能执行。同目录视频需使用一致的目标文件夹；字幕继续跟随原视频。</p>
    {plan.naming_groups?.map((group) => <section id={"naming-" + group.source_id} key={group.source_id} className="space-y-2">
      <p className="text-xs font-medium text-ink wrap-anywhere">{group.source_name}{plan.naming_issues?.[group.source_id] && ` · ${namingIssueMessage(plan.naming_issues[group.source_id])}`}</p>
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
