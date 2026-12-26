import { flushSync } from "react-dom";
import { Tabs } from "../../components/ui/Tabs";
import { Modal } from "../../components/ui/Modal";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import series from "./series.json";
import movie from "./movie.json";
import studio from "./studio.json";
import codeVersions from "./codeVersions.json";
import { useState } from "react";
import type { Account, Call, Task } from "../../api";
import { DirectoryBrowser } from "../../components/domain/DirectoryBrowser";
import { RulePreview } from "../../components/RulePreview";
import { Button } from "../../components/ui/Button";
import { Drawer } from "../../components/ui/Drawer";
import { Field, FieldGrid, Input, Select, Switch, Textarea } from "../../components/ui/FormControls";
import { useRulePreview } from "../../hooks/useRulePreview";
import { confirmDiscard, useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { archiveSummary, cleanupLabels, numberedOrganizerConfig, organizerSamples, type OrganizerConfig, type OrganizerDraft, type OrganizerPlan, type OrganizerRule } from "./organizer";
import { AddonEditor } from "./OrganizerAddons";
import { OrganizerAiSettings } from "./OrganizerAiSettings";
import { OrganizerNamingProfile } from "./OrganizerNamingProfile";
import { OrganizerLivePreview } from "./OrganizerLivePreview";
import { OrganizerPlanView } from "./OrganizerPlanView";
import { RenamePipelineEditor } from "./RenamePipelineEditor";

const movieSample = "Film/Film.2024.Original.mkv|4294967296\nFilm/Film.2024.2160p.WEB-DL.x265-Team.mkv|8589934592";
const seriesSample = "Show/Show.2024.S1E2.1080p.WEB-DL.x265-Team.mkv|1073741824\nShow/Show.2024.S1E3.mkv|1073741824";
const defaultConfig: OrganizerConfig = {
  version: 2, preserve_sidecars: true, min_video_bytes: 104857600, cleanup_mode: "KEEP",
  ...movie as Pick<OrganizerConfig, "folder_pipeline" | "filename_pipeline" | "folder_fallback_to_directory">,
};

const sizeChoices = [0, 50, 100, 500, 1024].map((mib) => ({
  bytes: mib * 1024 * 1024, label: mib ? `${mib} MiB` : "不限大小",
}));

export function OrganizerEditor({ inboxFolder,tasks, manual = false, rules, rule, accounts, call, save, onClose }: { inboxFolder?:import("../../api").Directory; tasks?: Task[]; manual?: boolean; rules: OrganizerRule[]; rule?: OrganizerRule; accounts: Account[]; call: Call; save: (draft: OrganizerDraft) => Promise<void>; onClose: () => void }) {
  const initial: OrganizerDraft = rule ? {
    policy_id: rule.policy_id, name: rule.name, account_id: rule.account_id, source_dir_id: rule.source_dir_id, source_dir_path: rule.source_dir_path,
    target_dir_id: rule.target_dir_id, target_dir_path: rule.target_dir_path, trash_dir_id: rule.trash_dir_id, trash_dir_path: rule.trash_dir_path,
    config: rule.policy_id ? rule.config : { ...rule.config, preserve_sidecars: true }, auto_trigger_sync: rule.auto_trigger_sync,
  } : { name: inboxFolder?.name.slice(0,128) ?? "", account_id: accounts[0]?.id || "", source_dir_id: inboxFolder?.id ?? "", source_dir_path: inboxFolder?.path ?? "", target_dir_id: "", target_dir_path: "", trash_dir_id: null, trash_dir_path: null, config: defaultConfig, auto_trigger_sync: true };
  const [draft, setDraft] = useState(initial);
  const [editingAi, setEditingAi] = useState(false);
  const [editingAddon, setEditingAddon] = useState(false);
  const policies = rules.filter(r => r.manual && r.enabled !== false && !r.retired_at && r.account_id === draft.account_id && r.config.cleanup_mode !== "DELETE");
  const linked = manual && rule ? rules.filter(r => r.policy_id === rule.id && !r.retired_at) : [];
  const [named, setNamed] = useState(!!rule);
  const dirs = [
    {label:"收件箱", id:draft.source_dir_id, path:draft.source_dir_path},
    {label:"归档目标", id:draft.target_dir_id, path:draft.target_dir_path},
    ...(draft.config.cleanup_mode === "MOVE_TO_TRASH_DIR"
      ? [{label:"杂项回收", id:draft.trash_dir_id, path:draft.trash_dir_path}] : []),
  ];
  const directoryIssue = dirs.flatMap(({label,id,path}, i) => {
    if (!id || !path) return [];
    if (id === "0" || path === "/") return [label + "不能使用网盘根目录，请选择子目录。"];
    return dirs.slice(0,i).filter(d => d.path && (id === d.id || path === d.path ||
      path.startsWith(d.path + "/") || d.path.startsWith(path + "/")))
      .map(d => d.label + "与" + label + "不能相同或互相包含，请选择独立目录。");
  })[0];
  const [customSize, setCustomSize] = useState(() =>
    !sizeChoices.some((choice) => choice.bytes === initial.config.min_video_bytes));
  const [customSample, setSample] = useState<string | null>(null);
  const sample = customSample ?? (draft.config.layout === "SEASONS" ? seriesSample : movieSample);
  const [existing, setExisting] = useState("");
  const [picker, setPicker] = useState<"source" | "target" | "trash" | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const dirty = useUnsavedChanges(editingAddon || JSON.stringify(draft) !== JSON.stringify(initial));
  const [testing, setTesting] = useState(false);
  const sampleBody = () => ({
    config: draft.config, entries: organizerSamples(sample, draft.config.min_video_bytes),
    existing_target_names: (draft.config.append_folder || draft.config.merge_existing_folders)
      ? existing.split("\n").map(s => s.trim()).filter(Boolean) : undefined,
  });
  const preview = useRulePreview<OrganizerPlan>(call, "/api/v1/previews/organizer-rule",
    { config: draft.config, sample, existing }, testing ? sampleBody : undefined);
  const changeConfig = (patch: Partial<OrganizerConfig>) => setDraft((d) => {
    const config = { ...d.config, ...patch };
    const executableCleanup = config.cleanup_mode === "KEEP" || config.cleanup_mode === "MOVE_TO_TRASH_DIR";
    if (config.layout === "PRESERVE" || !executableCleanup) config.append_folder = undefined;
    if (config.layout !== "SEASONS" || !executableCleanup || config.append_folder) config.merge_existing_folders = false;
    if (patch.merge_existing_folders) config.append_folder = undefined;
    if (!config.ai_fallback_enabled) {
      config.ai_provider_version = undefined;
      config.ai_allow_external = false;
    }
    if (!executableCleanup) config.auto_execute = false;
    return { ...d, config };
  });
  const close = async () => { if (!busy && await confirmDiscard()) onClose(); };
  const [tab, setTab] = useState("base");
  const section = (key: string) => ({hidden:manual && tab !== key, "data-section":key, className:"space-y-4"});
  return <Drawer title={manual ? (rule ? "编辑整理策略" : "新增整理策略") : rule ? "编辑收件箱" : "新增收件箱"} size="lg" onClose={() => void close()}>
    <form className="space-y-4" onInvalidCapture={e=>{
      if (!manual || e.currentTarget.querySelector("input:invalid,select:invalid,textarea:invalid") !== e.target) return;
      const target = e.target as HTMLElement;
      const key = target.closest<HTMLElement>("[data-section]")?.dataset.section;
      if (key) flushSync(()=>setTab(key));
      target.closest("details")?.setAttribute("open","");
    }} onSubmit={async (event) => {
      event.preventDefault(); if (busy || directoryIssue || editingAddon) return; setBusy(true); setError("");
      try {
        if (!manual && (!draft.source_dir_id || !draft.source_dir_path)) throw new Error("请选择收件箱目录");
        if ((!manual || draft.config.cleanup_mode === "MOVE_TO_TRASH_DIR" || draft.config.append_folder) && (!draft.target_dir_id || !draft.target_dir_path)) throw new Error("请选择归档目标目录");
        if (draft.config.cleanup_mode === "MOVE_TO_TRASH_DIR" && (!draft.trash_dir_id || !draft.trash_dir_path))
          throw new Error("请选择杂项回收目录");
        if (draft.config.ai_fallback_enabled && !draft.config.ai_provider_version) throw new Error("请选择 AI 命名服务或关闭 AI 兜底");
        if (draft.config.ai_fallback_enabled && draft.config.ai_allow_external && !await confirmAction("允许将命名失败的文件名和目录名发送给所选服务？请确认你信任该服务。")) return;
        if (draft.config.auto_execute && !await confirmAction(`允许规则“${draft.name}”自动移动和改名连续两次检查稳定的作品？目标为 ${draft.target_dir_path}。${archiveSummary(tasks,draft)}。${draft.config.ai_fallback_enabled ? "命名失败时将自动向所选 AI 服务发送必要的文件名和目录名。" : ""}只处理启用后新增的资源，已有文件和目录（含后续新增内容）保留原位。`)) return;
        const body = { ...draft };
        if (body.config.cleanup_mode !== "MOVE_TO_TRASH_DIR") { body.trash_dir_id = null; body.trash_dir_path = null; }
        if (linked.length && JSON.stringify(draft.config) !== JSON.stringify(rule?.config) &&
          !await confirmAction(`将更新 ${linked.length} 个收件箱的处理规则并关闭其自动归档。请检查新规则后分别重新开启。继续保存？`)) return;
        await save(body); dirty.current = false; onClose();
      } catch (e) { setError(e instanceof Error ? e.message : "保存失败"); }
      finally { setBusy(false); }
    }}>
      {manual && <Tabs label="策略编辑" value={tab} onChange={setTab}
        items={[["base","基础与归档"],["naming","命名规则"],["cleanup","附属文件与清理"],["sample","样本测试"]]}/>}
      <div {...section("base")}>
      <h3 className="text-sm font-semibold text-ink">1 · {manual ? "选择归档位置" : "选择来源和归档位置"}</h3>
      {manual && <p className="text-xs text-secondary">从网盘管理选择文件和文件夹后应用。原地改名无需归档目标。归档时可临时选择，指定杂项回收目录或追加目录时需先设默认目标。收件箱引用后使用各自的目标。</p>}
      {rule && !rule.policy_id && !rule.config.preserve_sidecars && rule.config.cleanup_mode !== "KEEP" &&
        <p className="text-xs text-warn">保存后将保留未跟随的图片、NFO 和字幕。已确认的执行仍按原清单处理。</p>}
      {linked.length > 0 && <p className="text-sm text-warn">引用此策略的收件箱 · {linked.map(r => r.name).join("、")}。修改处理规则后需重新开启自动归档。</p>}
      <FieldGrid>
        <Field><span>{manual ? "策略名称" : "收件箱名称"}</span><Input required maxLength={128} value={draft.name} onChange={(e) => { setNamed(true); setDraft({ ...draft, name: e.target.value }); }} /></Field>
        <Field><span>网盘账号</span><Select required value={draft.account_id} onChange={(e) => { setDraft({ ...draft, policy_id: null, config: { ...draft.config, auto_execute: false, append_folder: undefined }, name: named ? draft.name : "", account_id: e.target.value, source_dir_id: "", source_dir_path: "", target_dir_id: "", target_dir_path: "", trash_dir_id: null, trash_dir_path: null }); setPicker(null); }}><option value="">选择网盘账号</option>{accounts.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}</Select></Field>
      </FieldGrid>
      {!manual && (policies.length > 0 || draft.policy_id) && <Field><span>整理策略</span>
        <Select aria-label="收件箱整理策略" value={draft.policy_id ?? ""} onChange={e => {
          const policy = policies.find(p => p.id === e.target.value);
          setEditingAddon(false);
          setDraft({...draft, policy_id: policy?.id ?? null, config: {
            ...(policy?.config ?? { ...draft.config, preserve_sidecars: true }), auto_execute: false,
            isolated_sources: draft.config.isolated_sources, isolation_revision: draft.config.isolation_revision,
          }});
        }}>
          <option value="">独立配置</option>
          {policies.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
        </Select>
      </Field>}
      {([...(manual ? [] : ["source"]), "target", ...(draft.config.cleanup_mode === "MOVE_TO_TRASH_DIR" ? ["trash"] : [])] as const).map((kind) => {
        const prefix = kind as "source" | "target" | "trash";
        const title = prefix === "source" ? "收件箱目录" : prefix === "target" ? "归档目标目录" : "杂项回收目录";
        return <div key={kind} className="space-y-2">
          <Field><span>{title}</span><div className="flex min-w-0 gap-2">
            <Input readOnly aria-label={`${title}路径`} value={draft[`${prefix}_dir_path`] || ""} placeholder="请选择目录" />
            <Button type="button" aria-label={`选择${title}`} variant="secondary" disabled={!draft.account_id} onClick={() => setPicker(prefix)}>浏览</Button>
            {manual && prefix === "target" && draft.target_dir_id && <Button type="button" variant="ghost" onClick={() => setDraft({...draft,target_dir_id:"",target_dir_path:""})}>清除目标</Button>}
          </div></Field>
          {picker === prefix && <Modal title={"选择"+title} onClose={()=>setPicker(null)}><DirectoryBrowser accountId={draft.account_id} call={call} onClose={() => setPicker(null)} onSelect={(d) => { setError(""); setDraft({ ...draft, name: !named && prefix === "source" ? d.name.slice(0,128) : draft.name, config: prefix === "target" && !draft.policy_id ? { ...draft.config, append_folder: undefined } : draft.config, [`${prefix}_dir_id`]: d.id, [`${prefix}_dir_path`]: d.path }); setPicker(null); }} /></Modal>}
        </div>;
      })}
      </div>
      {directoryIssue && <p role="alert" className="text-sm text-warn">{directoryIssue}</p>}
      {draft.policy_id ? <p className="text-sm text-secondary">命名、归档方式和杂项处理沿用共享策略。选择独立配置可保留当前设置并解除引用。</p> : <>
      <div {...section("cleanup")}>
      <details className="space-y-3" open={manual || initial.config.cleanup_mode !== "KEEP" || !sizeChoices.some(choice => choice.bytes === initial.config.min_video_bytes)}>
        <summary className="cursor-pointer text-sm font-medium text-ink">
          视频筛选 · {sizeChoices.find(choice => choice.bytes === draft.config.min_video_bytes)?.label ?? `${draft.config.min_video_bytes} 字节`} · {!manual && draft.config.cleanup_mode === "DELETE" ? "云端删除（仅预演）" : cleanupLabels[draft.config.cleanup_mode]}
        </summary>
        <FieldGrid>
          <Field>
            <span>最小主视频大小</span>
            <Select value={customSize ? "custom" : draft.config.min_video_bytes}
              onChange={(event) => {
                const value = event.target.value;
                setCustomSize(value === "custom");
                if (value !== "custom") changeConfig({ min_video_bytes: Number(value) });
              }}>
              {sizeChoices.map(({ bytes, label }) => <option key={bytes} value={bytes}>{label}</option>)}
              <option value="custom">自定义大小</option>
            </Select>
          </Field>
          <Field><span>杂项清理方式</span><Select aria-label="杂项清理方式" value={draft.config.cleanup_mode} onChange={(e) => changeConfig({ cleanup_mode: e.target.value as OrganizerConfig["cleanup_mode"] })}>{Object.entries(cleanupLabels).map(([mode, label]) => <option key={mode} value={mode}>{mode === "DELETE" && !manual ? "云端删除（仅预演）" : label}</option>)}</Select></Field>
        </FieldGrid>
        {customSize && <Field><span>最小主视频体积（字节）</span>
          <Input required type="number" onInvalid={event => event.currentTarget.closest("details")?.setAttribute("open", "")} min={0} max={1099511627776} value={draft.config.min_video_bytes}
            onChange={(e) => changeConfig({ min_video_bytes: Number(e.target.value) })} />
        </Field>}
        <Switch label="字幕跟随视频" checked={!draft.config.keep_subtitles} onChange={v=>changeConfig({keep_subtitles:!v})} />
        <Switch label="同名 NFO 跟随视频" checked={!!draft.config.follow_nfo} onChange={v=>changeConfig({follow_nfo:v})} />
        <Switch label="同名图片跟随视频" checked={!!draft.config.follow_images} onChange={v=>changeConfig({follow_images:v})} />
        <p className="text-xs text-muted">归档时仅同目录、同名且归属明确的 NFO 和图片可跟随。其余图片、NFO 和未匹配字幕保留原位，所在目录不会整体回收。</p>
        {draft.config.cleanup_mode === "DELETE" && (
          manual ? <>
            <p className="text-xs text-danger">整批归档核验成功后，将所选文件夹内的常见杂项和空目录移入 115 回收站。未知格式保留，含未归档视频的文件夹跳过清理。</p>
          </> : <p className="text-xs text-danger">预演会列出拟删除的杂项。此模式暂不支持执行。</p>
        )}
      </details>
      </div>
      <div {...section("naming")}>
      <h3 className="text-sm font-semibold text-ink">2 · 命名与入库</h3>
      {draft.config.layout === "SEASONS" && !draft.config.append_folder && (draft.config.cleanup_mode === "KEEP" || draft.config.cleanup_mode === "MOVE_TO_TRASH_DIR") && <Switch label="同名剧集自动追加到已有目录" description="选择整个剧集库（如 /Series）作为归档目标时，新剧自动建目录，已有连载剧的新剧集、新季目录与后到字幕会安全追加到对应剧集目录，不覆盖已有文件。" checked={!!draft.config.merge_existing_folders} onChange={(v) => changeConfig({ merge_existing_folders: v })} />}
      {draft.config.layout !== "PRESERVE" && !draft.config.merge_existing_folders && (draft.config.cleanup_mode === "KEEP" || draft.config.cleanup_mode === "MOVE_TO_TRASH_DIR") && draft.target_dir_path && <Switch label="追加到已选作品目录" description={draft.config.layout === "SEASONS" ? "请直接选择剧集主目录（如 Show (2024)）。新剧集与后到字幕会按 Season XX 追加到已有或新季目录，已有文件保持不动。" : "请直接选择含原版的作品文件夹。仅向该目录追加同一作品的新版本或后到字幕，已有文件保持不动。"} checked={!!draft.config.append_folder} onChange={(v) => changeConfig({ append_folder: v ? draft.target_dir_path.split("/").filter(Boolean).at(-1) : undefined })} />}
      {(draft.config.append_folder || draft.config.merge_existing_folders) && <Field><span>试跑时模拟已有文件（每行一个，仅用于样本）</span><Textarea placeholder={draft.config.merge_existing_folders ? "Show (2024)/Season 01/Show - S01E01.mkv" : draft.config.layout === "SEASONS" ? "Season 01/Show - S01E01.mkv" : "Film (2024).mkv"} value={existing} onChange={e => setExisting(e.target.value)} /></Field>}
      <div className="grid gap-2 sm:grid-cols-2">
        {([["电影多版本", movie, "Film (2024)/Film (2024).mkv"], ["剧集 / 动漫", series, "Show (2024)/Season 01/Show - S01E02.mkv"]] as const).map(([label, preset, example]) => {
          const active = draft.config.layout === ("layout" in preset ? preset.layout : undefined)
            && draft.config.folder_fallback_to_directory === false
            && JSON.stringify(draft.config.filename_pipeline) === JSON.stringify(preset.filename_pipeline)
            && JSON.stringify(draft.config.folder_pipeline) === JSON.stringify(preset.folder_pipeline);
          return <button key={label} type="button" aria-label={label} aria-pressed={active}
            className="min-w-0 space-y-1 rounded-lg border border-line p-3 text-left text-sm aria-pressed:border-accent aria-pressed:bg-subtle"
            onClick={() => changeConfig({ layout: undefined, ...structuredClone(preset) as Partial<OrganizerConfig> })}>
            <span className="font-medium text-ink">{label}{active && " ✓"}</span>
            <code className="block text-xs text-muted wrap-anywhere">{example}</code>
          </button>;
        })}
      </div>
      <p className="text-xs text-muted">电影名需带年份，剧集名需带季集号。切换模板会替换改名步骤，手填样本保留。</p>
      <details className="space-y-2">
        <summary className="cursor-pointer text-sm text-secondary">更多模板与原名保留</summary>
        <p className="text-xs text-muted">原名直通和轻度清洗保留子目录，并清空命名验收方案、关闭 AI。</p>
        <div className="flex flex-wrap gap-2">
          <Button type="button" size="sm" variant="secondary" onClick={() => {
            const preset = structuredClone(numberedOrganizerConfig);
            changeConfig({ layout: undefined, folder_pipeline: preset.folder_pipeline, filename_pipeline: preset.filename_pipeline, folder_fallback_to_directory: true });
          }}>按编号整理</Button>
          {([["片商日期", studio], ["番号多版本", codeVersions]] as const).map(([label, preset]) =>
            <Button key={label} type="button" size="sm" variant="secondary" onClick={() => changeConfig({layout: undefined, ...structuredClone(preset) as Partial<OrganizerConfig>})}>{label}</Button>)}
          <Button type="button" size="sm" variant="ghost" onClick={() => changeConfig({ layout: undefined, folder_pipeline: { input: "DIRECTORY_NAME", steps: [] }, filename_pipeline: { input: "VIDEO_STEM", steps: [] }, folder_fallback_to_directory: false })}>沿用目录名和视频名</Button>
          {["原名直通", "轻度清洗"].map(label => <Button key={label} type="button" size="sm" variant="secondary" onClick={() => {
            const steps = label === "轻度清洗" ? structuredClone(numberedOrganizerConfig.folder_pipeline.steps.slice(0, 1)) : [];
            changeConfig({ layout: "PRESERVE", naming_profile: null, ai_fallback_enabled: false, folder_fallback_to_directory: false,
              folder_pipeline: { input: "DIRECTORY_NAME", steps }, filename_pipeline: { input: "VIDEO_STEM", steps: structuredClone(steps) } });
          }}>{label}</Button>)}
        </div>
      </details>
      {draft.config.layout === "PRESERVE" && <p className="text-xs text-muted">每个来源目录单独归档，裸视频跳过。短片请检查最小体积。</p>}
      {draft.config.layout === "SEASONS" && <p className="text-xs text-muted">例如 Show.2024.S1E2.mkv → Show (2024)/Season 01/Show - S01E02.mkv</p>}
      <details onInvalidCapture={(e) => { e.currentTarget.open = true; }} className="space-y-3 rounded-lg border border-line p-3">
        <summary className="cursor-pointer text-sm font-medium text-ink">
          自定义改名规则 · 文件夹 {draft.config.folder_pipeline.steps.length} 步，视频 {draft.config.filename_pipeline.steps.length} 步
        </summary>
        <div className="space-y-2">
        <p className="text-sm font-medium text-ink">正则改名管道</p>
        <p className="text-xs text-muted">每一步接收上一步的输出。捕获组用 $1 或 ${"${name}"}，紧接文字时用 ${"${1}"}，美元符号用 $$；匹配忽略大小写可加 (?i)。视频扩展名自动保留，字幕跟随视频改名。</p>
      </div>
      <RenamePipelineEditor title="文件夹名管道" folder value={draft.config.folder_pipeline} onChange={(folder_pipeline) => changeConfig({ folder_pipeline })} />
      {draft.config.folder_pipeline.input === "VIDEO_STEM" && <Switch label="视频规则未命中时尝试下载目录名" description="启用后也会核对目录与视频产出的文件夹名；不一致时跳过。" checked={draft.config.folder_fallback_to_directory} onChange={(v) => changeConfig({ folder_fallback_to_directory: v })} />}
      <RenamePipelineEditor title="视频名管道" value={draft.config.filename_pipeline} onChange={(filename_pipeline) => changeConfig({ filename_pipeline })} />
      </details>
      <details className="space-y-3 rounded-lg border border-line p-3" onInvalidCapture={(e) => { e.currentTarget.open = true; }}>
        <summary className="cursor-pointer wrap-anywhere text-sm font-medium text-ink">
          命名验收 · {draft.config.naming_profile?.name || "未设置"} · AI 兜底{draft.config.ai_fallback_enabled ? "已开启" : "已关闭"}
        </summary>
        {draft.config.layout !== "PRESERVE" && <OrganizerNamingProfile editingAi={editingAi} editAi={() => setEditingAi(true)} call={call} config={draft.config} onChange={changeConfig} />}
      </details>
      {manual && <AddonEditor onEditing={setEditingAddon} config={draft.config} change={changeConfig}
        sources={rules.filter(r => r.manual && !r.retired_at && r.id !== rule?.id && r.account_id === draft.account_id)} />}
      </div>
      </>}
      <div {...section("base")}>
      {!manual && <>
        {(draft.config.cleanup_mode === "KEEP" || draft.config.cleanup_mode === "MOVE_TO_TRASH_DIR")
          ? <Switch label="自动归档" description="仅在收到网盘事件后等待 60 秒检查，再等至少 60 秒复查。无事件授权时请手动整理。仅归档连续两次稳定的新增作品。下载未完成、冲突和隔离项保留原位。" checked={!!draft.config.auto_execute} onChange={v => changeConfig({ auto_execute: v })} />
          : <p className="text-xs text-muted">选择保留杂项或移到杂项回收目录后可启用自动归档。</p>}
      </>}
      <p className="text-xs text-secondary wrap-anywhere">{manual && !draft.target_dir_id ? "按本次操作的实际目录匹配入库任务。" : archiveSummary(tasks, draft)}</p>
      <Switch label="整理完成后触发同步" description="归档成功后，通知匹配目标目录的同步任务入库" checked={draft.auto_trigger_sync} onChange={(v) => setDraft({ ...draft, auto_trigger_sync: v })} />
      {!manual && draft.source_dir_id && !directoryIssue && <OrganizerLivePreview
        key={JSON.stringify([draft.account_id,draft.source_dir_id,draft.source_dir_path])} account={draft.account_id}
        source={{id:draft.source_dir_id,path:draft.source_dir_path}} target={draft.target_dir_path} config={draft.config} busy={busy} />}
      </div>
      <div {...section("sample")}>
      <details open={manual || undefined} onToggle={e => { if (!e.currentTarget.open) setTesting(false); }}>
        <summary className="cursor-pointer text-sm font-medium text-ink">用样本测试整理规则</summary>
        <RulePreview title="样本即时试跑" description="每行输入相对路径，可追加 |字节数；目录以 / 结尾。试跑仅使用当前草稿，不请求网盘。" busy={preview.busy} error={preview.error} run={() => testing ? void preview.run(sampleBody) : setTesting(true)}>
        <Field><span>样本文件列表</span><Textarea className="font-mono" value={sample} onChange={(e) => setSample(e.target.value)} /></Field>
        {preview.result && <OrganizerPlanView key={preview.result.plan_hash} plan={preview.result} />}
        </RulePreview>
      </details>
      </div>
      {error && <p role="alert" className="text-xs text-danger wrap-anywhere">{error}</p>}
      <div className="sticky bottom-0 space-y-2 rounded-lg border border-line bg-surface p-3">
      <p className="text-xs text-secondary wrap-anywhere">{manual ? "手动选择" : draft.source_dir_path || "未选收件箱"} → {draft.target_dir_path || (manual ? "原地改名或临时选目标" : "未选归档目录")} · {draft.config.auto_execute ? "自动归档" : "手动确认"}</p>
      <div className="flex flex-wrap justify-end gap-2"><Button type="button" variant="secondary" disabled={busy} onClick={() => void close()}>取消</Button><Button type="submit" disabled={!!directoryIssue || editingAddon} loading={busy}>{manual ? "保存策略" : "保存收件箱"}</Button></div></div>
    </form>
    {editingAi && <OrganizerAiSettings call={call} onClose={() => setEditingAi(false)} />}
  </Drawer>;
}
