import { useEffect, useRef, useState } from "react";
import type { Call, DirectoryPage } from "../../api";
import { Button } from "../../components/ui/Button";
import { Field, Input } from "../../components/ui/FormControls";
import { useRulePreview } from "../../hooks/useRulePreview";
import { useConsole } from "../../lib/console";
import { OrganizerPlanView } from "./OrganizerPlanView";
import type { NamingEdit, OrganizerConfig, OrganizerEntry, OrganizerPlan } from "./organizer";

export type Listing = DirectoryPage & { files: { id: string; name: string; size_bytes: string }[] };
export type Review = { entries: OrganizerEntry[]; edits: NamingEdit[] };
type Root = { id: string; path: string };
type Props = {
  account: string;
  source: Root;
  selected?: OrganizerEntry[];
  config: OrganizerConfig;
  revision?: string;
  target: string;
  busy: boolean;
  check?: (review?: Review) => void;
};

export function listingEntries(page: Listing, prefix = ""): OrganizerEntry[] {
  return [...page.directories.map(d => ({...d, size_bytes:null})), ...page.files].map(row => ({
    file_id: row.id, parent_id: page.current.id, name: row.name,
    relative_path: prefix + row.name, is_dir: row.size_bytes === null,
    size_bytes: row.size_bytes ?? "0", sha1: null, mtime: null,
  }));
}

const limit = 256;
// Only explicitly requested folders are read. Never show a partial tree as complete.
async function loadTree(call: Call, account: string, root: Root, prefix: string, budget: number, signal: AbortSignal) {
  const entries: OrganizerEntry[] = [];
  const seen = new Set([root.id]);
  const queue = [{...root, prefix}];
  let pages = 0;
  for (const dir of queue) {
    let offset: string | null = "0";
    do {
      if (++pages > 512 || dir.prefix.split("/").length > 9) throw new Error("目录层级或页数过多，请缩小范围");
      const query = new URLSearchParams({parent_id:dir.id, offset, limit:"100", include_files:"true"});
      const page: Listing = await call("/api/v1/accounts/" + account + "/directories?" + query, "GET", undefined, signal);
      if (page.current.id !== dir.id || page.current.path !== dir.path || !page.files)
        throw new Error("目录位置或内容已变化，请刷新后重试");
      for (const entry of listingEntries(page, dir.prefix)) {
        if (seen.has(entry.file_id)) throw new Error("目录条目重复，请刷新后重试");
        seen.add(entry.file_id);
        if (entries.length >= budget) throw new Error("实时预览最多包含 256 个文件及目录，请缩小范围或直接核对执行计划");
        entries.push(entry);
        if (entry.is_dir) queue.push({id:entry.file_id, path:dir.path + "/" + entry.name, prefix:entry.relative_path + "/"});
      }
      offset = page.next_offset;
    } while (offset !== null);
  }
  return entries;
}

export function OrganizerLivePreview({account, source, selected, config, target, busy, check, revision}: Props) {
  const {call} = useConsole();
  const [trees, setTrees] = useState(new Map<string, OrganizerEntry[]>());
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);
  const folders = config.rename_only ? [] : selected ? selected.filter(e => e.is_dir).map(e => ({
    id:e.file_id, path:source.path + "/" + e.name, prefix:e.name + "/",
  })) : [{...source, prefix:""}];
  const missing = folders.filter(d => !trees.has(d.id));
  const entries = [...(selected ?? []), ...folders.flatMap(d => trees.get(d.id) ?? [])];
  const load = async () => {
    if (request.current) return;
    const controller = request.current = new AbortController();
    setLoading(true); setError("");
    try {
      const retained = new Set(folders.map(d => d.id));
      setTrees(old => new Map([...old].filter(([id]) => retained.has(id))));
      let budget = limit - entries.length;
      for (const dir of missing) {
        const rows = await loadTree(call, account, dir, dir.prefix, budget, controller.signal);
        if (controller.signal.aborted) return;
        budget -= rows.length;
        setTrees(old => new Map(old).set(dir.id, rows));
      }
    } catch (e) {
      if (!controller.signal.aborted) setError(e instanceof Error ? e.message : "读取目录失败");
    } finally {
      request.current = null;
      if (!controller.signal.aborted) setLoading(false);
    }
  };
  if (missing.length || entries.length > limit) return <div className="flex flex-wrap items-center gap-2">
    {!!missing.length && <Button type="button" size="sm" loading={loading} disabled={busy} onClick={() => void load()}>
      {selected ? "加载所选文件夹预览" : "加载收件箱预览"}
    </Button>}
    {(error || entries.length > limit) && <p role="alert" className="text-xs text-warn">{error || "实时预览最多包含 256 项，请缩小选择范围"}</p>}
    {check && <Button type="button" size="sm" variant="secondary" disabled={busy || loading} onClick={() => check()}>直接核对执行计划</Button>}
  </div>;
  return <>
    {!!folders.length && <Button type="button" size="sm" variant="ghost" disabled={busy || loading} onClick={() => setTrees(new Map())}>清空目录预览及修正</Button>}
    {!entries.length ? <p className="text-sm text-muted">收件箱为空</p> :
    <Results key={JSON.stringify([revision, entries.map(e => e.file_id)])} selected={selected} entries={entries} config={config} target={target} source={source} busy={busy} check={check} />}</>;
}

function Results({entries, config, target, source, busy, check, selected}: Omit<Props,"account"> & {entries:OrganizerEntry[]}) {
  const {call} = useConsole();
  const [edits, setEdits] = useState<NamingEdit[]>([]);
  const [active, setActive] = useState<NamingEdit>();
  const body = {live:true, config, entries, edits};
  const preview = useRulePreview<Omit<OrganizerPlan,"plan_hash">>(call, "/api/v1/previews/organizer-rule", body, () => body);
  const result = preview.result;
  const change = (value: NamingEdit) => {
    setActive(value);
    setEdits(old => [...old.filter(e => e.file_id !== value.file_id), value]);
  };
  return <section aria-label="实时整理预览" className="min-w-0 space-y-3 rounded-lg border border-line p-3">
    <p className="text-sm font-medium wrap-anywhere">实时预览 · {entries.length} 项 → {target || "待选归档目录"}</p>
    <p className="text-xs text-secondary">仅计算已加载的内容。目标占用和来源变化将在执行前核对。{config.ai_fallback_enabled && "预览期间不调用 AI。"}</p>
    {active && <div className="space-y-2">
      <p className="text-xs wrap-anywhere">{entries.find(e => e.file_id === active.file_id)?.relative_path}</p>
      <div className="grid gap-2 sm:grid-cols-2">
        {!config.rename_only && <Field>目标文件夹<Input disabled={busy} value={active.folder_name} onChange={e => change({...active, folder_name:e.target.value})}/></Field>}
        <Field>视频基名<Input disabled={busy} value={active.file_stem} onChange={e => change({...active, file_stem:e.target.value,folder_name:config.rename_only ? e.target.value : active.folder_name})}/></Field>
      </div>
      <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => {setEdits(old => old.filter(e => e.file_id !== active.file_id)); setActive(undefined);}}>撤销本项修改</Button>
    </div>}
    {preview.error ? <p role="alert" className="text-xs text-danger">{preview.error}</p> : !result && <p role="status">正在计算…</p>}
    {check && <Button type="button" disabled={busy || !result} onClick={() => check({entries, edits})}>核对执行计划</Button>}
    {result && <div className="max-h-[50vh] overflow-auto">
      <OrganizerPlanView plan={{...result,rename_only:config.rename_only,source_path:selected ? source.path : undefined}}
        onCorrect={check ? value => setActive(edits.find(e => e.file_id === value.file_id) ?? value) : undefined} busy={busy}/>
    </div>}
  </section>;
}
