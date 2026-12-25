import { useState } from "react";
import { Button } from "../../components/ui/Button";
import { Input, Select } from "../../components/ui/FormControls";
import { namingIssueMessage, organizerExecutionBlockReasons, organizerStatuses, type OrganizerPlan, type OrganizerRule } from "./organizer";

const guidance: Record<string, string> = {
  SKIP_TARGET_EXISTS: "先检查归档目录中的同名文件。确认是不同版本后调整命名，再重新预演。",
  SKIP_PLAN_CONFLICT: "多个来源指向同一位置，请分别核对片名、年份和版本。",
  SKIP_FILENAME_CONFLICT: "检查多版本标记或季集号，确保每个视频有独立名称。",
  SKIP_AMBIGUOUS_FOLDER: "核对目录名与视频名的年份和片名，避免把不同作品合并。",
  SKIP_AMBIGUOUS_SUBTITLES: "核对字幕对应的视频、语言和版本，再重新预演。",
  SKIP_UNMATCHED: "电影请检查年份，剧集请检查季集号。可用原文件名试跑规则。",
  SKIP_NAMING_REQUIRED: "检查命名方案的必填信息，修正后保存为新预演。",
  SKIP_INVALID_NAME: "检查目标名称中的路径分隔符和无效字符。",
  MISSING_FILE_IDENTITY: "请等待下载完成后重新扫描，确认文件大小和 SHA1 可用。",
  SKIP_DOWNLOADING: "请检查下载任务和未完成的临时文件，完成后再整理。",
  SKIP_ISOLATED: "解除隔离后，请重新扫描以判断能否归档。",
};

type Props = {
  filters: InboxFilters;
  setFilters: (filters: InboxFilters) => void;
  plan: OrganizerPlan;
  rule: OrganizerRule;
  busy: boolean;
  onEdit: (source: string) => void;
  onScan: () => void;
  onIsolation: (ids: string[], isolate: boolean) => void;
};

export type InboxFilters = { search: string; reason: string; page: number };
export const initialFilters: InboxFilters = { search: "", reason: "", page: 0 };

export function OrganizerInbox({ plan, rule, busy, onEdit, onScan, onIsolation, filters, setFilters }: Props) {
  const { search, reason } = filters;
  const [skipped, setSkipped] = useState<string[]>([]);
  const [picked, setPicked] = useState<string[]>([]);
  const [view, setView] = useState("待处理");
  const reset = (patch: Partial<InboxFilters> = {}) => {
    setPicked([]);
    setFilters({ ...filters, page: 0, ...patch });
  };
  const held = new Set(rule.config.isolated_sources || []);
  const skippedIds = new Set(skipped);
  const groups = new Map(plan.naming_groups?.map(g => [g.source_id, g]));
  const items = new Map(plan.items.map(i => [i.source.source_id, i]));
  const rows = plan.items.flatMap(item => {
    const id = item.source.source_id;
    const code = plan.execution_block_reasons?.[item.item_id] || item.status;
    if (held.has(id) || code === "READY" || code === "SKIP_ISOLATED") return [];
    return [{ id, name: item.source.source_name, code, tab: skippedIds.has(id) ? "本次跳过" : "待处理" }];
  });
  for (const id of held) rows.push({ id, name: items.get(id)?.source.source_name || "来源 ID " + id, code: "SKIP_ISOLATED", tab: "已隔离" });
  const current = rows.filter(r => r.tab === view);
  const filtered = current.filter(r => (!reason || r.code === reason) && r.name.toLowerCase().includes(search.trim().toLowerCase()));
  const page = Math.min(filters.page, Math.max(0, Math.ceil(filtered.length / 25) - 1));
  const visible = filtered.slice(page * 25, (page + 1) * 25);
  const label = (code: string) => organizerStatuses[code] || organizerExecutionBlockReasons[code] || code;
  const frozen = busy || !rule.enabled && rule.enabled !== undefined;
  return <div className="space-y-3" aria-label="待处理明细">
    <div className="flex flex-wrap gap-2">
      {["待处理", "本次跳过", "已隔离"].map(tab => <Button key={tab} size="sm" variant={view === tab ? "primary" : "ghost"} onClick={() => { setView(tab); reset(initialFilters); }}>{tab}（{rows.filter(r => r.tab === tab).length}）</Button>)}
      <Button size="sm" variant="secondary" disabled={frozen} onClick={onScan}>{plan.draft ? "重新核对" : "重新核对后修正"}</Button>
    </div>
    <p className="text-xs text-muted">本次跳过仅隐藏当前列表中的条目。隔离会让这条规则持续跳过该文件或整个目录，不移动网盘文件。修改隔离清单后请重新预演。</p>
    <div className="grid gap-2 sm:grid-cols-2">
      <Input aria-label="搜索待处理来源" placeholder="搜索文件或目录" value={search} onChange={e => { reset({search:e.target.value}); }} />
      <Select aria-label="按异常原因筛选" value={reason} onChange={e => { reset({reason:e.target.value}); }}>
        <option value="">全部原因</option>
        {[...new Set([...current.map(r => r.code), ...(reason ? [reason] : [])])].map(code => <option key={code} value={code}>{label(code)}</option>)}
      </Select>
    </div>
    {visible.length === 0 ? <p className="text-sm text-muted">当前筛选下没有条目。</p> : <>
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="ghost" size="sm" onClick={() => setPicked(visible.map(r => r.id))}>全选本页</Button>
        <Button variant="ghost" size="sm" disabled={!picked.length} onClick={() => setPicked([])}>取消选择</Button>
        {view !== "已隔离" && <Button variant="secondary" size="sm" disabled={!picked.length || busy} onClick={() => {
          setSkipped(view === "待处理" ? [...skipped, ...picked] : skipped.filter(id => !picked.includes(id))); reset();
        }}>{view === "待处理" ? "跳过所选" : "恢复所选"}（{picked.length}）</Button>}
        {view !== "本次跳过" && <Button variant="secondary" size="sm" disabled={busy || !picked.length || !rule.rule_hash} onClick={() => onIsolation(picked, view !== "已隔离")}>{view === "已隔离" ? "解除隔离" : "隔离所选"}（{picked.length}）</Button>}
      </div>
      {visible.map(({ id, name, code }) => <div key={id} className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
        <label className="flex min-w-0 items-start gap-2 text-sm text-ink">
          <Input type="checkbox" checked={picked.includes(id)} onChange={e => setPicked(e.target.checked ? [...picked, id] : picked.filter(v => v !== id))} />
          <span className="wrap-anywhere">{name}<span className="block text-xs text-secondary">{label(code)}{plan.naming_issues?.[id] && " · " + namingIssueMessage(plan.naming_issues[id])}</span></span>
        </label>
        {view === "待处理" && plan.draft && !!groups.get(id)?.videos.length && <Button size="sm" variant="ghost" disabled={frozen || !!plan.execution || !!plan.superseded_by} onClick={() => onEdit(id)}>修正命名</Button>}
        <div className="w-full space-y-1 text-xs text-secondary wrap-anywhere">
          <p>来源 ID · <code>{id}</code></p>
          {items.get(id)?.files.map(file => <p key={file.source.file_id}>
            {file.metadata ? "附属文件" : file.subtitle ? "字幕" : "视频"} · <code>{file.source.relative_path}</code> → <code>{[items.get(id)?.folder_name, ...(file.directories || []), file.target_name].filter(Boolean).join("/")}</code>
          </p>)}
          {items.get(id)?.folder_name && <p>预计目标 · <code>{rule.target_dir_path}/{items.get(id)?.folder_name}</code></p>}
          {guidance[code] && <p>{guidance[code]}</p>}
        </div>
      </div>)}
      {filtered.length > 25 && <div className="flex items-center gap-2 text-xs">
        <Button size="sm" disabled={!page} onClick={() => { reset({page:page-1}); }}>上一页</Button>
        {page+1} / {Math.ceil(filtered.length/25)}
        <Button size="sm" disabled={(page+1)*25 >= filtered.length} onClick={() => { reset({page:page+1}); }}>下一页</Button>
      </div>}
    </>}
  </div>;
}
