import { useEffect, useState } from "react";
import { Button } from "../../components/ui/Button";
import { Field, Input } from "../../components/ui/FormControls";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import type { NamingEdit, OrganizerPlan } from "./organizer";
import { namingIssueMessage } from "./organizer";
export function OrganizerNamingView({ initial, plan, busy, onNaming, onDirtyChange }: { initial?: Record<string,NamingEdit>; plan: Omit<OrganizerPlan,"plan_hash">; busy: boolean; onNaming: (edits: NamingEdit[], retry: boolean) => Promise<void>; onDirtyChange: (dirty: boolean) => void }) {
  const [draft, setDraft] = useState<Record<string, NamingEdit>>(initial ?? {});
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
  const items = new Map(plan.items.map(item => [item.source.source_id, item]));
  const candidates = new Map(plan.naming_candidates?.map(candidate => [candidate.file_id, candidate]));
  const files = new Map(plan.items.flatMap(item => item.files.map(file => [file.source.file_id, file] as const)));
  return <div className="space-y-3 rounded-lg border border-line p-3" aria-label="命名候选编辑">
    <p className="text-sm font-medium text-ink">命名候选</p>
    {plan.superseded_by && <p className="text-xs text-warn">此计划已被修改替代，请读取最近计划。</p>}
    <p className="text-xs text-muted">应用后保留来源未变且仍可执行的勾选项，请核对新名称。同目录视频使用相同的目标文件夹，字幕跟随视频。</p>
    {plan.naming_groups?.map(group => {
      const item = items.get(group.source_id);
      const rows = group.videos.map(video => {
        const candidate = candidates.get(video.file_id);
        const file = files.get(video.file_id);
        const original = {
          file_id: video.file_id,
          folder_name: candidate?.folder_name || item?.folder_name || "",
          file_stem: candidate?.file_stem || file?.target_name.replace(/\.[^.]+$/, "") || "",
        };
        return { video, candidate, original, value: draft[video.file_id] || original };
      });
      const changed = rows.filter(row => draft[row.video.file_id]);
      function shareFolder(folder_name: string) {
        setDraft(previous => {
          const next = { ...previous };
          for (const { value } of rows) {
            if (value.folder_name !== folder_name) next[value.file_id] = { ...value, folder_name };
          }
          return next;
        });
      }
      return <section id={"naming-" + group.source_id} key={group.source_id} className="space-y-2">
      <p className="text-xs font-medium text-ink wrap-anywhere">{group.source_name}{plan.naming_issues?.[group.source_id] && ` · ${namingIssueMessage(plan.naming_issues[group.source_id])}`}</p>
      {rows.map(({video, candidate, value}) => {
        const change = (patch: Partial<NamingEdit>) => setDraft((d) => ({ ...d, [video.file_id]: { ...value, ...patch } }));
        return <div key={video.file_id} className="space-y-1"><p className="text-xs text-secondary wrap-anywhere">{video.name} · {candidate?.origin === "manual" ? "人工修改（已锁定）" : candidate?.origin === "ai" ? "AI 候选" : "正则"}</p><div className="grid gap-2 md:grid-cols-2"><Field><span>目标文件夹</span><Input autoCapitalize="none" spellCheck={false} disabled={unavailable} aria-label={`目标文件夹 ${video.name}`} value={value.folder_name} onChange={(e) => change({ folder_name: e.target.value })} /></Field><Field><span>视频基名</span><Input autoCapitalize="none" spellCheck={false} disabled={unavailable} aria-label={`视频基名 ${video.name}`} value={value.file_stem} onChange={(e) => change({ file_stem: e.target.value })} /></Field></div>
          {rows.length > 1 && value.folder_name.trim() && rows.some(row => row.value.folder_name !== value.folder_name) &&
            <Button size="sm" variant="secondary" disabled={unavailable}
              aria-label={`将 ${video.name} 的目标文件夹应用到本组`}
              onClick={() => shareFolder(value.folder_name)}>将此文件夹应用到本组 {rows.length} 个视频</Button>}
          {candidate?.origin === "ai" && <p className="text-xs text-muted wrap-anywhere">{Object.entries(candidate.fields).filter(([, f]) => !!f.value).map(([name, f]) => `${name}: ${f.value}${f.evidence ? `（原文 ${f.evidence.quote}）` : ""}`).join("；")}</p>}</div>;
      })}
      {changed.length > 0 && <div className="space-y-1 rounded-lg bg-subtle p-3 text-xs wrap-anywhere">
        <p className="font-medium">待预演修改 · {changed.length} 个视频</p>
        {changed.map(({video, original, value}) => <p key={video.file_id}>
          {video.name} · <code>{original.folder_name || "未定"}/{original.file_stem || "未定"}</code>
          {" → "}<code>{value.folder_name || "未定"}/{value.file_stem || "未定"}</code>
        </p>)}
        <Button size="sm" variant="ghost" disabled={unavailable} onClick={() => setDraft(previous => {
          const next = { ...previous };
          for (const {video} of changed) delete next[video.file_id];
          return next;
        })}>撤销本组修改</Button>
      </div>}
    </section>;
    })}
    {error && <p role="alert" className="text-xs text-danger">{error}</p>}
    <div className={`flex flex-wrap gap-2 ${Object.keys(draft).length ? "max-md:sticky max-md:bottom-[calc(4.5rem+env(safe-area-inset-bottom))] bg-surface py-2" : ""}`}><Button disabled={unavailable || !Object.keys(draft).length} onClick={() => void apply(false)}>应用命名修改</Button>{plan.ai_fallback_enabled && <Button variant="secondary" disabled={unavailable} onClick={() => void apply(true)}>重试 AI 命名失败项</Button>}</div>
  </div>;
}
