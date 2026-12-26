import { toast } from "../../components/ui/Toast";
import { DropdownMenu } from "../../components/ui/Popover";
import { supportsOfflineDownload, supportsOrganizer } from "../../lib/drivers";
import { NewDriveFolder } from "../../components/domain/NewDriveFolder";
import { useCallback, useEffect, useRef, useState } from "react";
import { ChevronRight, File, Folder, RefreshCw } from "lucide-react";
import { DirectoryBrowser } from "../../components/domain/DirectoryBrowser";
import type { Account, Directory, Task } from "../../api";
import { Button, ButtonLink } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { Input, Select } from "../../components/ui/FormControls";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { useConsole } from "../../lib/console";
import { bytes, formatError } from "../../lib/format";
import { navigate, useRoute } from "../../lib/router";
import { AddonOrder } from "./OrganizerAddons";
import { archiveSummary, renameSummary, type OrganizerRule } from "./organizer";

import { OrganizerLivePreview, listingEntries, type Listing, type Review } from "./OrganizerLivePreview";
type Props = {
  accounts: Account[];
  tasks?: Task[];
  rules: OrganizerRule[];
  busy: boolean;
  create: (account: string, inbox?:Directory) => void;
  preview: (rule: OrganizerRule, page: Listing, ids: string[], order?: string[], target?: Directory, review?: Review, renameOnly?: boolean) => void;
};

export function DriveBrowser(props: Props) {
  const route = useRoute();
  const accounts = props.accounts.filter(a => a.status === "ACTIVE");
  const [choice, choose] = useState(route.query.get("account_id"));
  const account = choice ? accounts.find(a => a.id === choice) : accounts[0];
  return <Card title="网盘管理" flush description="双击打开文件夹，触屏轻点打开。右键或点行尾菜单查看更多操作。"
    actions={account && <Select aria-label="管理网盘账号" value={account.id} disabled={props.busy}
      onChange={e => choose(e.target.value)}>
      {accounts.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
    </Select>}>
    {account ? <DirectoryContents {...props} account={account} key={account.id + ":" + account.token_version + ":" + route.query.get("parent_id")} />
      : <div className="p-4"><ButtonLink href="#/storage/sources">连接支持文件管理的网盘账号</ButtonLink></div>}
  </Card>;
}

function DirectoryContents({account, tasks, rules, busy, create, preview}: Props & {account: Account}) {
  const {call, openDownload, overview, taskSource} = useConsole();
  const route = useRoute();
  const [parent, setParent] = useState(() => route.query.get("account_id") === account.id ? route.query.get("parent_id") || "0" : "0");
  const anchor = useRef("");
  const [recent, remember] = useState<Directory[]>([]);
  const policySelect = useRef<HTMLDivElement>(null);
  const download = (directory: Directory) => openDownload({accountId:account.id, directory});
  const organizing = supportsOrganizer(account);
  const [renameIntent,setRenameIntent] = useState(false);
  const canDownload = supportsOfflineDownload(account) && !overview?.recovery?.held;
  const [revision, refresh] = useState(0);
  const [page, setPage] = useState<Listing>();
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const [search, setSearch] = useState("");
  const [mode,setMode] = useState<{key:string;rename:boolean}>();
  const [picked, setPicked] = useState<string[]>([]);
  const [policy, setPolicy] = useState(route.query.get("policy") ?? "");
  const choices = rules.filter(r => r.manual && r.account_id === account.id && r.enabled !== false && !r.retired_at);
  const rule = choices.find(r => r.id === policy);
  const [override, setOverride] = useState<{key:string; order:string[]}>();
  const key = JSON.stringify([rule?.id, rule?.rule_hash]);
  const renameOnly = mode?.key === key ? mode.rename : renameIntent || (!!rule && !rule.target_dir_id);
  const [picking, setPicking] = useState(false);
  const [destination, setDestination] = useState<{key: string; dir: Directory}>();
  const target = destination?.key === key ? destination.dir : undefined;
  const order = override?.key === key ? override.order : rule?.config.addon_order ?? [];
  const live = useRef<AbortController | null>(null);
  const read = useCallback(async (offset: string, before?: Listing) => {
    live.current?.abort();
    const controller = live.current = new AbortController();
    setLoading(true);
    setError("");
    try {
      const query = new URLSearchParams({parent_id:parent, limit:"100", offset, include_files:"true"});
      const data = await call<Listing>("/api/v1/accounts/" + account.id + "/directories?" + query, "GET", undefined, controller.signal);
      if (controller.signal.aborted) return;
      if (data.current.id !== parent || (before && data.current.path !== before.current.path))
        throw new Error("目录位置已变化，请刷新");
      const directories = [...(before?.directories ?? []), ...data.directories];
      const files = [...(before?.files ?? []), ...data.files];
      if (new Set([...directories, ...files].map(row => row.id)).size !== directories.length + files.length)
        throw new Error("目录内容已变化，请刷新后重新选择");
      setPage({...data, directories, files});
    } catch (e) {
      if (!controller.signal.aborted) setError(formatError(e));
    } finally {
      if (!controller.signal.aborted) setLoading(false);
    }
  }, [call, account.id, parent]);
  useEffect(() => {
    void read("0");
    return () => live.current?.abort();
  }, [read, revision]);
  async function open(id: string, doubleClick = false) {
    if (picked.length && !(doubleClick && picked.length === 1 && picked[0] === id) && !await confirmAction("切换或刷新目录会清空已选项目，是否继续？")) return;
    anchor.current = "";
    if (page && parent !== "0" && id !== parent) remember(old => [page.current, ...old.filter(d => d.id !== parent)].slice(0,5));
    setRenameIntent(false); setOverride(undefined); setDestination(undefined); setPicking(false); setPicked([]); setSearch(""); setPage(undefined);
    setParent(id); refresh(v => v+1);
  }
  const rows = [...(page?.directories ?? []).map(d => ({...d, size_bytes:null})), ...(page?.files ?? [])]
    .filter(row => row.name.toLowerCase().includes(search.trim().toLowerCase()));
  const selected = new Set(picked);
  const all = rows.length > 0 && rows.every(row => selected.has(row.id));
  const atRoot = parent === "0";
  const selectable = organizing && !atRoot;
  function startTask(directory: Directory) {
    const key = String(Date.now());
    taskSource.current={accountId:account.id,version:account.token_version,directory,key};
    navigate("tasks/new",{account_id:account.id,from:key});
  }
  function applyPolicy(id:string, rename:boolean) {
    if (!selected.has(id)) setPicked([id]);
    setRenameIntent(rename);
    setMode(undefined);
    requestAnimationFrame(()=>policySelect.current?.querySelector("select")?.focus());
  }
  function toggle(ids: string[], add: boolean) {
    const next = new Set(picked);
    for (const id of ids) { if (add) next.add(id); else next.delete(id); }
    if (next.size > 200) return toast("每次最多选择 200 项，请缩小选择范围", true);
    setPicked([...next]);
  }
  function selectRow(id: string, event: React.MouseEvent) {
    if (!selectable || busy) return;
    const start = rows.findIndex(r => r.id === anchor.current);
    const end = rows.findIndex(r => r.id === id);
    if (event.shiftKey && start >= 0) {
      toggle(rows.slice(Math.min(start,end), Math.max(start,end)+1).map(r=>r.id), true);
    } else {
      anchor.current = id;
      if (event.ctrlKey || event.metaKey) toggle([id], !selected.has(id));
      else setPicked([id]);
    }
  }
  const shortcuts = [
    ...rules.filter(r => !r.manual && r.account_id === account.id && !r.retired_at && r.enabled !== false)
      .map(r => ({id:r.source_dir_id,label:"收件箱 · " + r.source_dir_path})),
    ...(tasks ?? []).filter(t => t.account_id === account.id && !t.source_task_id && t.enabled)
      .map(t => ({id:t.remote_root_id,label:"同步 · " + t.remote_root_path})),
    ...recent.map(d => ({id:d.id,label:"最近 · " + d.path})),
  ].filter(d => d.id && d.id !== parent);
  return <div className="text-sm" onKeyDown={e => {
    if (busy || !selectable || (e.target as HTMLElement).closest('dialog, input:not([type=checkbox]), select, textarea, [popover]')) return;
    if (e.key === "Escape") {anchor.current = ""; setPicked([]); setRenameIntent(false);}
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
      e.preventDefault();
      toggle(rows.map(r=>r.id), true);
    }
  }}>
    <div className="flex flex-wrap items-center justify-between gap-3 border-b border-line p-4">
      <nav aria-label="网盘路径" className="flex min-w-0 flex-wrap items-center gap-1">
        {(page?.breadcrumbs ?? []).map((d,i) => <span key={d.id} className="flex min-w-0 items-center gap-1">
          {i > 0 && <ChevronRight size={14} className="shrink-0 text-muted" />}
          <button className="py-1 text-accent wrap-anywhere disabled:text-ink" disabled={busy || d.id === parent}
            onClick={() => void open(d.id)}>{d.id === "0" ? "根目录" : d.name}</button>
        </span>)}
        {!page && !atRoot && <Button variant="ghost" size="sm" onClick={() => void open("0")}>返回根目录</Button>}
      </nav>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        {!!shortcuts.length && <Select aria-label="快捷目录" value="" disabled={busy} onChange={e => void open(e.target.value)}>
          <option value="">快捷目录</option>
          {shortcuts.map((d,i)=><option key={i} value={d.id}>{d.label}</option>)}
        </Select>}
        <Input type="search" aria-label="搜索当前目录" placeholder="搜索已加载的文件和文件夹" value={search} onChange={e => setSearch(e.target.value)} />
        {page && canDownload && <Button size="sm" variant="secondary" disabled={busy} onClick={()=>download(page.current)}>下载到此处</Button>}
        {page && <NewDriveFolder key={parent} accountId={account.id} page={page}
          disabled={busy || loading || !!picked.length} enter={id => void open(id)} />}
        <Button size="icon" variant="secondary" aria-label="刷新网盘目录" disabled={busy || loading} onClick={() => void open(parent)}><RefreshCw size={15}/></Button>
      </div>
    </div>
    <div ref={policySelect} hidden={!selectable || !picked.length} className="space-y-2 border-b border-line bg-subtle/25 p-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-xs text-secondary">已选 {picked.length} / 200 项</span>
        <Button variant="ghost" size="sm" disabled={busy || !picked.length} onClick={() => {anchor.current=""; setPicked([]); setRenameIntent(false);}}>清空选择</Button>
        <div className="min-w-0 grow">
          <Select aria-label="整理策略" value={rule?.id ?? ""} disabled={busy} onChange={e => {setDestination(undefined); setPicking(false); setOverride(undefined); setMode(undefined); setPolicy(e.target.value);}}>
            <option value="">选择整理策略</option>
            {choices.map(r => <option key={r.id} value={r.id}>{r.name}</option>)}
          </Select>
        </div>
        <Button variant="secondary" size="sm" disabled={busy} onClick={() => create(account.id)}>新增策略</Button>
      </div>
      {rule && !!rule.config.addons?.length && <div className="space-y-2 rounded-lg border border-line p-3">
        <div className="flex items-center justify-between"><span className="font-medium">附加策略 · 仅本次</span>
          <Button variant="ghost" size="sm" disabled={busy || override?.key !== key} onClick={() => setOverride(undefined)}>恢复默认组合</Button>
        </div>
        <AddonOrder title={rule.name} addons={rule.config.addons} order={order} disabled={busy} change={order => setOverride({key,order})} />
      </div>}
      {rule && !atRoot && <label className="flex items-center gap-2 text-sm"><Input type="checkbox" checked={renameOnly} disabled={busy} onChange={e => setMode({key,rename:e.target.checked})} />原地改名</label>}
      {rule && !atRoot && page && !error && <p className="text-xs text-secondary wrap-anywhere">
        {renameOnly ? renameSummary(tasks, rule, page.current.path) : target || rule.target_dir_id
          ? <>归档至 {target?.path ?? rule.target_dir_path} · {archiveSummary(tasks, rule, target?.path ?? rule.target_dir_path)}</>
          : "请先选择本次归档目标"}
      </p>}
      {rule && !renameOnly && <div className="flex gap-2">
        <Button size="sm" variant="secondary" disabled={busy} onClick={() => setPicking(true)}>{rule.target_dir_id || target ? "更改本次归档目标" : "选择本次归档目标"}</Button>
        {target && <Button size="sm" variant="ghost" disabled={busy} onClick={() => setDestination(undefined)}>{rule.target_dir_id ? "恢复默认目标" : "清除目标"}</Button>}
        {picking && <DirectoryBrowser call={call} accountId={account.id} onClose={() => setPicking(false)}
          onSelect={dir => { setDestination({key, dir}); setPicking(false); }} />}
      </div>}
      {page && rule && (renameOnly || target || rule.target_dir_id) && !atRoot && !!picked.length && !error && <OrganizerLivePreview
        revision={key + String(renameOnly)} account={account.id} source={page.current} selected={listingEntries(page).filter(e => selected.has(e.file_id))}
        config={{...rule.config, addon_order:order,...(renameOnly ? {rename_only:true,cleanup_mode:"KEEP" as const,append_folder:undefined,merge_existing_folders:false} : {})}} target={renameOnly ? page.current.path : target?.path ?? rule.target_dir_path} busy={busy || loading}
        check={review => preview(rule, page, picked, rule.config.addons?.length ? order : undefined, renameOnly ? undefined : target, review, renameOnly || undefined)} />}
      <p className="text-xs text-muted">{renameOnly ? "只改名勾选的文件和文件夹，不移动、不清理。配套字幕需同时勾选。文件夹内的名称保持不变。" : "文件夹会递归整理。单选视频时请同时勾选需要的同级字幕。搜索不会取消已有勾选。"}</p>
    </div>
    {error && <p role="alert" className="p-4 text-danger">{error}</p>}
    {page && selectable && <label className="flex items-center gap-3 border-b border-line px-4 py-2 text-xs text-secondary">
      <Input type="checkbox" checked={all} disabled={busy || !rows.length || (!all && selected.size + rows.filter(r => !selected.has(r.id)).length > 200)}
        onChange={e => toggle(rows.map(r => r.id), e.target.checked)} />
      全选当前结果（{rows.length}）
    </label>}
    {rows.map(row => <div key={row.id} tabIndex={-1}
      onContextMenu={e => {
        if (busy || (e.target as HTMLElement).closest("[popover]")) return;
        e.preventDefault();
        const trigger = e.currentTarget.querySelector<HTMLButtonElement>("button[popovertarget]");
        trigger?.focus();
        if (!e.currentTarget.querySelector(":popover-open")) trigger?.click();
      }}
      onClick={e => {
        if ((e.target as HTMLElement).closest("button,input,[popover]")) return;
        e.currentTarget.focus();
        selectRow(row.id,e);
      }}
      onDoubleClick={e => {
        if (!busy && row.size_bytes === null && !(e.target as HTMLElement).closest("button,input,[popover]")) void open(row.id,true);
      }}
      className={"flex min-w-0 select-none items-center gap-3 border-b border-line px-4 py-3 hover:bg-subtle " + (selected.has(row.id) ? "bg-accent/10" : "")}>
      {selectable && <Input type="checkbox" aria-label={"选择 " + row.name} checked={selected.has(row.id)}
        disabled={busy || (!selected.has(row.id) && picked.length >= 200)} onChange={e => {anchor.current=row.id; toggle([row.id], e.target.checked);}}/>}
      {row.size_bytes === null
        ? <><Folder size={17} className="shrink-0 text-accent"/><button className="min-w-0 text-left font-medium text-accent wrap-anywhere" disabled={busy} onClick={e => {
            if (e.detail===0 || (e.nativeEvent as PointerEvent).pointerType==="touch") void open(row.id,true);
            else if (e.detail===1) selectRow(row.id,e);
          }} onDoubleClick={()=>void open(row.id,true)}>{row.name}</button></>
        : <><File size={17} className="shrink-0 text-muted"/><span className="min-w-0 grow wrap-anywhere">{row.name}</span><span className="shrink-0 text-xs text-muted">{bytes(row.size_bytes)}</span></>}
      <span className="ml-auto"><DropdownMenu label={"更多操作 " + row.name} trigger="⋯" items={[
        ...(row.size_bytes === null ? [
          {label:"打开",run:()=>void open(row.id),disabled:busy},
          {label:"设为同步目录",run:()=>startTask(row),disabled:busy},
          ...(organizing ? [{label:"设为收件箱",run:()=>create(account.id,row),disabled:busy}] : []),
          ...(canDownload ? [{label:"下载到此处",run:()=>download(row),disabled:busy}] : []),
        ] : []),
        ...(selectable ? [
          {label:"应用策略整理",disabled:busy,run:()=>applyPolicy(row.id,false)},
          {label:"原地改名",disabled:busy,run:()=>applyPolicy(row.id,true)},
        ] : []),
        {label:"刷新目录",run:()=>void open(parent),disabled:busy || loading},
      ]}/></span>
    </div>)}
    {!!picked.length && <div className="sticky bottom-2 mx-auto flex w-fit items-center gap-3 rounded-xl border border-line bg-surface px-4 py-2 shadow-float">
      <span>已选 {picked.length} 项</span>
      <Button size="sm" disabled={busy} onClick={()=>policySelect.current?.querySelector("select")?.focus()}>应用策略整理</Button>
      <Button size="sm" variant="ghost" disabled={busy} onClick={() => {anchor.current=""; setPicked([]); setRenameIntent(false);}}>取消选择</Button>
    </div>}
    {loading && <p role="status" className="p-4 text-center text-muted">正在读取目录…</p>}
    {!loading && !error && !rows.length && <p className="p-4 text-center text-muted">{search ? "已加载内容中没有匹配项" : "目录为空"}</p>}
    {page?.next_offset && <div className="p-3 text-center">
      <Button variant="secondary" size="sm" disabled={loading || busy} onClick={() => void read(page.next_offset!, page)}>加载更多</Button>
    </div>}
  </div>;
}
