import { Button } from "../../components/ui/Button";
import { Field, FieldGrid, Input, Switch, Textarea } from "../../components/ui/FormControls";
import type { OrganizerConfig, NamingProfile } from "./organizer";
const code: NamingProfile = { name: "番号", instructions: "从原文件名和下载目录提取番号；保留明确存在的分片。不要猜测。可选分片为空时返回空字符串。", fields: ["code", "part"], required_fields: ["code"], folder_template: "{code}", filename_template: "{code}{part}", folder_pattern: "^[A-Za-z]+-[0-9]+$", filename_pattern: "^[A-Za-z]+-[0-9]+(?:-CD[0-9]+)?$" };
const movie: NamingProfile = { name: "标题", instructions: "提取输入中明确存在的影片标题，去除广告和发布标签。不要补充年份、翻译或搜索影片。", fields: ["title"], required_fields: ["title"], folder_template: "{title}", filename_template: "{title}", folder_pattern: null, filename_pattern: null };
export function OrganizerNamingProfile({ config, onChange }: { config: OrganizerConfig; onChange: (patch: Partial<OrganizerConfig>) => void }) {
  const profile = config.naming_profile;
  const change = (patch: Partial<NamingProfile>) => profile && onChange({ naming_profile: { ...profile, ...patch } });
  return <div className="space-y-3 rounded-lg border border-line p-3">
    <p className="text-sm font-medium text-ink">命名方案与 AI 兜底</p>
    <p className="text-xs text-muted">方案用于验收改名结果。仅在开启 AI 兜底后，正则未通过时才会发送名称。候选仍需预演确认。</p>
    <div className="flex flex-wrap gap-2"><Button type="button" size="sm" variant="secondary" onClick={() => onChange({ naming_profile: structuredClone(code) })}>载入番号方案</Button><Button type="button" size="sm" variant="secondary" onClick={() => onChange({ naming_profile: structuredClone(movie) })}>载入标题方案</Button><Button type="button" size="sm" variant="ghost" onClick={() => onChange({ naming_profile: null, ai_fallback_enabled: false })}>仅使用正则</Button></div>
    {profile && <>
      <details onInvalidCapture={(e) => { e.currentTarget.open = true; }} className="space-y-3">
        <summary className="cursor-pointer wrap-anywhere text-sm">自定义命名方案 · {profile.name} · {profile.folder_template}/{profile.filename_template}</summary>
      <FieldGrid><Field><span>方案名称</span><Input required maxLength={128} value={profile.name} onChange={(e) => change({ name: e.target.value })} /></Field><Field><span>提取字段（逗号分隔）</span><Input required value={profile.fields.join(",")} onChange={(e) => change({ fields: e.target.value.split(",").map((v) => v.trim()) })} /></Field></FieldGrid>
      <Field><span>必填字段（逗号分隔）</span><Input value={(profile.required_fields || []).join(",")} onChange={(e) => change({ required_fields: e.target.value ? e.target.value.split(",").map((v) => v.trim()) : [] })} /></Field>
      <FieldGrid><Field><span>文件夹模板</span><Input required value={profile.folder_template} onChange={(e) => change({ folder_template: e.target.value })} /></Field><Field><span>视频名模板（不含扩展名）</span><Input required value={profile.filename_template} onChange={(e) => change({ filename_template: e.target.value })} /></Field></FieldGrid>
      <p className="text-xs text-muted">模板用 {"{字段名}"} 引用提取结果，例如 {"{title} ({year})"}。字段依据必须来自原名称，扩展名与字幕由 Vane 保留。</p>
      <FieldGrid><Field><span>文件夹验收正则（可留空）</span><Input value={profile.folder_pattern || ""} onChange={(e) => change({ folder_pattern: e.target.value || null })} /></Field><Field><span>视频名验收正则（可留空）</span><Input value={profile.filename_pattern || ""} onChange={(e) => change({ filename_pattern: e.target.value || null })} /></Field></FieldGrid>
      <Field><span>AI 命名要求</span><Textarea maxLength={4096} value={profile.instructions} onChange={(e) => change({ instructions: e.target.value })} /></Field>
      </details>
      <Switch label="正则命名失败时调用 AI" description="发送必要的文件名和下载目录名，生成冻结候选；接口未配置或无法判断时保留待处理项。" checked={config.ai_fallback_enabled || false} onChange={(v) => onChange({ ai_fallback_enabled: v })} />
    </>}
  </div>;
}
