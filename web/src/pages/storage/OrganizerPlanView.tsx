import { useState } from "react";
import { OrganizerNamingView } from "./OrganizerNamingView";
import { recycleSummary, type NamingEdit } from "./organizer";
import { OrganizerTraceView } from "./OrganizerTraceView";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Drawer } from "../../components/ui/Drawer";
import { Input } from "../../components/ui/FormControls";
import { organizerExecutionBlockReasons, organizerStatuses, type OrganizerItem, type OrganizerPlan } from "./organizer";

function DirectoryTree({ paths }: { paths: string[][] }) {
  const directories = new Map<string, string[][]>();
  const files: string[] = [];
  for (const [name, ...rest] of paths) {
    if (!rest.length) files.push(name);
    else {
      if (!directories.has(name)) directories.set(name, []);
      directories.get(name)?.push(rest);
    }
  }
  return <ul className="space-y-1 border-l border-line pl-2 font-mono text-xs wrap-anywhere">
    {[...directories].map(([name, children]) => <li key={"dir-" + name}>
      <span className="font-medium text-ink">{name}/</span>
      <DirectoryTree paths={children} />
    </li>)}
    {files.map((name,i) => <li key={i}>{name}</li>)}
  </ul>;
}

function ComparePaths({items,rename}: {items: OrganizerItem[];rename?:boolean}) {
  const files = items.flatMap(item => rename && item.source.is_dir && item.folder_name ? [{before:[item.source.source_name],after:[item.folder_name]}] : item.files.map(file => ({
    before: file.source.relative_path.split("/"),
    after: [item.folder_name, ...(file.directories || []), file.target_name].filter((part): part is string => !!part),
  })));
  return <div className="grid min-w-0 gap-3 sm:grid-cols-2">
    <div className="min-w-0"><h4 className="mb-2 text-sm">{rename ? "当前目录 · 改名前" : "收件箱 · 整理前"}</h4>
      <DirectoryTree paths={files.map(f => f.before)} /></div>
    <div className="min-w-0"><h4 className="mb-2 text-sm text-accent">{rename ? "当前目录 · 改名后" : "归档目录 · 预计整理后"}</h4>
      <DirectoryTree paths={files.map(f => f.after)} /></div>
  </div>;
}

type Carry = { selected: string[]; removed: number; changed: boolean; edits?: Record<string,NamingEdit>; dropped?:number };

export function selectedSources(plan: OrganizerPlan, sources: string[]): Carry {
  const eligible = new Set(plan.execution_supported_item_ids);
  const selected = plan.items.filter(item => sources.includes(item.source.source_id) &&
    item.status === "READY" && eligible.has(item.item_id)).map(item=>item.item_id);
  return {selected,removed:0,changed:false};
}

// Restore only in the editor. Even a previously applied name needs a fresh preview.
export function restoreDraft(before: OrganizerPlan, after: OrganizerPlan, ids: string[], pending: NamingEdit[]): Carry {
  const carry = carrySelection(before,after,ids);
  const edits: Record<string,NamingEdit> = {};
  const manual = before.naming_candidates?.filter(c=>c.origin==="manual") ?? [];
  const wanted = new Map([...manual,...pending].map(e=>[e.file_id,e]));
  const facts = (plan:OrganizerPlan) => new Map(plan.naming_groups?.flatMap(g=>g.videos.map(v=>[
    v.file_id, JSON.stringify([g.source_id,v.parent_id,v.relative_path,v.name,v.size_bytes,v.sha1,v.mtime])
  ] as const)));
  if (before.rule_id===after.rule_id && before.rule_hash===after.rule_hash && before.source_path===after.source_path) {
    const old = facts(before);
    for (const [id,identity] of facts(after)) {
      const e = wanted.get(id);
      if (e && old.get(id)===identity) edits[id]={file_id:id,folder_name:e.folder_name,file_stem:e.file_stem};
    }
  }
  return {...carry,edits,dropped:wanted.size-Object.keys(edits).length};
}

export function carrySelection(before: OrganizerPlan, after: OrganizerPlan, ids: string[]): Carry {
  const identity = (item: OrganizerItem) => JSON.stringify([
    item.source.source_id, item.source.source_name, item.source.is_dir,
    item.files.map(f => JSON.stringify([f.source.file_id, f.source.parent_id, f.source.relative_path, f.source.size_bytes, f.source.sha1, f.source.mtime])).sort(),
  ]);
  const previous = new Map(before.items.filter(i=>ids.includes(i.item_id)).map(i=>[identity(i),i]));
  const selected: string[] = [];
  let changed = before.target_path !== after.target_path || before.cleanup_mode !== after.cleanup_mode || before.rename_only !== after.rename_only;
  if (before.rule_id === after.rule_id && before.source_path === after.source_path && before.rule_hash === after.rule_hash) {
    for (const item of after.items) {
      const old = previous.get(identity(item));
      if (!old || item.status !== "READY" || !after.execution_supported_item_ids?.includes(item.item_id)) continue;
      selected.push(item.item_id);
      previous.delete(identity(item));
      if (old.folder_name !== item.folder_name || JSON.stringify(old.files) !== JSON.stringify(item.files) ||
        old.remove_source_dir !== item.remove_source_dir || JSON.stringify(old.cleanup) !== JSON.stringify(item.cleanup)) changed = true;
    }
  }
  return {selected, removed:ids.length-selected.length, changed};
}

export function OrganizerPlanView({ plan, carry, selection = false, busy = false, onExecute, onNaming, onCorrect }: { plan: Omit<OrganizerPlan,"plan_hash">; carry?:Carry; onCorrect?: (value:NamingEdit) => void; selection?: boolean; busy?: boolean; onExecute?: (ids: string[]) => void; onNaming?: (edits: NamingEdit[], retry: boolean, selected:string[]) => Promise<void> }) {
  const [compare, setCompare] = useState(selection);
  const [selected, setSelected] = useState<string[]>(carry?.selected ?? []);
  const [namingDirty, setNamingDirty] = useState(!!Object.keys(carry?.edits ?? {}).length);
  const [detail, setDetail] = useState<OrganizerItem | null>(null);
  const groups = new Map(plan.naming_groups?.map(group => [group.source_id, group.videos]));
  const ready = plan.items.filter((i) => i.status === "READY");
  const chosen = plan.items.filter((i) => selected.includes(i.item_id));
  const eligible = new Set(plan.execution_supported_item_ids);
  const supported = (id: string) => eligible.has(id);
  const selectable = ready.filter(i => supported(i.item_id)).map(i => i.item_id);
  const locked = busy || !!plan.execution || !!plan.superseded_by;
  const keep = plan.cleanup_mode === "KEEP";
  const trash = plan.cleanup_mode === "MOVE_TO_TRASH_DIR";
  const recycle = plan.cleanup_mode === "DELETE" && !!plan.source_path;
  const executableCleanup = keep || trash || recycle;
  return (
    <div className="space-y-3" aria-label="整理计划明细">
      <p className="text-xs text-muted">共 {plan.items.length} 项，预演就绪 {ready.length} 项，跳过 {plan.items.length - ready.length} 项。{selection && `满足执行条件 ${selectable.length} 项。`}</p>
      {!!plan.addon_order?.length && <p className="text-sm text-ink wrap-anywhere">执行顺序 · 主策略 → {plan.addon_order.join(" → ")}</p>}
      {onNaming && <OrganizerNamingView initial={carry?.edits} plan={plan} busy={busy} onNaming={(edits,retry)=>onNaming(edits,retry,selected)} onDirtyChange={setNamingDirty} />}
      {!plan.items.length && <p className="py-4 text-sm text-muted">收件箱中没有可整理的视频或下载目录。</p>}
      {!!carry?.dropped && <p role="alert">有 {carry.dropped} 个命名修改因来源或策略变化未恢复。</p>}
      {!!carry?.removed && <p role="status">有 {carry.removed} 项已变化或不可执行，已取消勾选。新增项目请手动选择。</p>}
      {carry?.changed && <p role="alert" className="text-warn">目标名称、去向或清理清单已变化，请在执行前重新核对。</p>}
      {selection && <div className="flex flex-wrap items-center gap-2">
        <Button type="button" size="sm" variant="secondary" disabled={locked || !selectable.length} onClick={() => setSelected(selectable)}>全选可执行项（{selectable.length}）</Button>
        <Button type="button" size="sm" variant="ghost" disabled={locked || !selected.length} onClick={() => setSelected([])}>清空选择</Button>
        <span className="text-xs text-muted" role="status">已选 {selected.length} 项</span>
      </div>}
      {!!ready.length && <details className="space-y-3 rounded-lg border border-line p-3"
        open={compare} onToggle={event => setCompare(event.currentTarget.open)}>
        <summary className="cursor-pointer text-sm font-medium">对比整理前后目录 · {chosen.length ? `已选 ${chosen.length} 项` : `全部就绪 ${ready.length} 项`}</summary>
        <p className="text-xs text-muted">{plan.rename_only ? "仅改名所选对象，文件夹内的名称保持不变。" : "仅展示预演中的视频和字幕相对路径。"}跳过项与杂项不在图中，展开对比不会选择或移动文件。</p>
        {compare && <ComparePaths rename={plan.rename_only} items={chosen.length ? chosen : ready} />}
      </details>}
      {plan.items.map((item) => (
        <section key={item.item_id} className="min-w-0 space-y-2 rounded-lg border border-line p-3">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <label className="flex min-w-0 items-start gap-2 text-sm text-ink">
              {selection && <Input type="checkbox" aria-label={`选择 ${item.source.source_name}`} checked={selected.includes(item.item_id)} disabled={locked || item.status !== "READY" || !supported(item.item_id)} onChange={(e) => setSelected((ids) => e.target.checked ? [...ids, item.item_id] : ids.filter((id) => id !== item.item_id))} />}
              <span className="wrap-anywhere font-medium">{item.source.source_name}</span>
            </label>
            <Badge tone={item.status === "READY" ? "good" : "warn"}>{organizerStatuses[item.status] || item.status}</Badge>
          </div>
          {item.files.length > 0 ? <ul className="divide-y divide-line text-xs text-secondary">
            {item.files.map(file => (
              <li key={file.source.file_id} className="grid gap-2 py-2 sm:grid-cols-2">
                <div className="min-w-0 space-y-1">
                  <p className="text-muted">整理前{file.metadata ? " · 附属文件" : file.subtitle && " · 字幕"}</p>
                  <code className="block wrap-anywhere">{file.source.relative_path}</code>
                </div>
                <div className="min-w-0 space-y-1">
                  <p className="text-accent">预计整理后</p>
                  <code className="block wrap-anywhere">{[item.folder_name, ...(file.directories || [])].filter(Boolean).map((dir,i) =>
                    <span key={i} className="text-muted">{dir}/</span>)}<span className="font-medium text-ink">{file.target_name}</span></code>
                </div>
              </li>
            ))}
          </ul> : item.folder_name && <p className="text-xs text-secondary wrap-anywhere">目标文件夹：<code>{item.folder_name}</code></p>}
          {onCorrect && groups.get(item.source.source_id)?.map(video => {
            const file = item.files.find(f => f.source.file_id === video.file_id);
            return <Button key={video.file_id} type="button" size="sm" variant="ghost" disabled={busy}
              onClick={() => onCorrect({file_id:video.file_id, folder_name:item.folder_name ?? "",
                file_stem:(file?.target_name ?? video.name).replace(/\.[^.]+$/, "")})}>修正 {video.name}</Button>;
          })}
          <div className="flex flex-wrap items-center gap-2 text-xs text-muted">
            <span>{plan.rename_only ? "仅改名，不清理" : keep ? "保留杂项和原目录" : recycle ? `移入 115 回收站 · ${recycleSummary([item]).text}${item.source.is_dir && !item.remove_source_dir ? "，原目录保留" : ""}` : `拟清理杂项 ${item.cleanup.filter((e) => !e.is_dir).length} 个文件、${item.cleanup.filter((e) => e.is_dir).length} 个目录${item.remove_source_dir ? "，并清理原下载目录" : "，保留原目录残留"}`}</span>
            {selection && item.status === "READY" && !supported(item.item_id) && <span className="text-warn">{organizerExecutionBlockReasons[plan.execution_block_reasons?.[item.item_id] || ""] || "当前项不满足执行条件，请检查文件类型、大小、SHA1 和名称冲突"}</span>}
            {(item.cleanup.length > 0 || (recycle && item.remove_source_dir)) && <Button type="button" size="sm" variant="ghost" onClick={() => setDetail(item)}>查看杂项</Button>}
          </div>
        </section>
      ))}
      {plan.traces && plan.traces.length > 0 && <OrganizerTraceView traces={plan.traces} />}
      {selection && <div className="space-y-2 rounded-lg border border-warn-line bg-warn-soft p-3">
        <p className="text-xs text-warn">已选 {selected.length} 项，{plan.rename_only ? `原地改名范围含 ${chosen.filter(i=>i.source.is_dir).length} 个文件夹、` : "拟移动"} {chosen.reduce((n, i) => n + i.files.filter((f) => !f.subtitle && !f.metadata).length, 0)} 个视频、{chosen.reduce((n, i) => n + i.files.filter((f) => f.subtitle).length, 0)} 个字幕{chosen.some(i=>i.files.some(f=>f.metadata)) && `、${chosen.flatMap(i=>i.files).filter(f=>f.metadata).length} 个附属文件`}。{keep ? "杂项与原目录全部保留。" : trash ? "仅清单中可整体回收的源目录移入杂项回收目录。" : recycle ? `归档核验后移入 115 回收站 · ${recycleSummary(chosen).text}。` : "云端删除模式仅支持预演，请改用保留杂项或杂项回收目录。"}</p>
        <Button disabled={busy || namingDirty || !!plan.execution || !!plan.superseded_by || !plan.write_enabled || !executableCleanup || !selected.length || selected.some((id) => !supported(id)) || !onExecute} loading={busy} onClick={() => onExecute?.(selected)}>执行选中整理（{selected.length}）</Button>
        {namingDirty && <p className="text-xs text-warn">请先应用或撤销命名修改。</p>}
        <p className="text-xs text-warn">{plan.execution ? "此预演已消费，请查看执行记录。" : plan.write_enabled ? "确认后会复核来源和目标，检查通过才开始整理。" : "当前计划不可执行，请检查维护状态或重新预览。"}</p>
      </div>}
      {detail && <Drawer title="拟清理的杂项" description={detail.source.source_name} onClose={() => setDetail(null)}>
        <ul className="space-y-2 text-xs text-secondary">{detail.cleanup.map((entry) => <li key={entry.file_id} className="wrap-anywhere"><code>{entry.relative_path}</code>（{entry.is_dir ? "目录" : `${entry.size_bytes} 字节`}）</li>)}
          {recycle && detail.remove_source_dir && <li className="wrap-anywhere"><code>{detail.source.source_name}</code>（清空后的原目录）</li>}
        </ul>
        <p className="mt-4 text-xs text-muted">{keep ? "KEEP 会保留全部杂项和原目录。" : trash ? "归档完成后，原目录及上述残留杂项会一并移入配置的杂项回收目录。"  : recycle ? "整批归档核验通过后，以上文件和空目录将按父目录分批移入 115 回收站，逐项核验。" : "云端删除模式仅支持预演，不会永久删除文件。"}</p>
      </Drawer>}
    </div>
  );
}
