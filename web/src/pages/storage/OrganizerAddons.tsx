import { useRef, useState } from "react";
import { ArrowDown, ArrowUp, GripVertical } from "lucide-react";
import { Button } from "../../components/ui/Button";
import { Field, FieldGrid, Input, Select } from "../../components/ui/FormControls";
import type { NamingAddon, OrganizerConfig, OrganizerRule } from "./organizer";

const ltx: NamingAddon = {name:"LTX", position:"SUFFIX", text:"LTX", separator:"-", file:true, folder:false};

export function AddonOrder({addons, order, change, title, disabled}: {
  addons: NamingAddon[]; order: string[]; change: (names:string[]) => void; title:string; disabled?:boolean;
}) {
  const dragging = useRef<number | null>(null);
  const move = (from:number, to:number) => {
    if (disabled || from === to || from < 0 || from >= order.length || to < 0 || to >= order.length) return;
    const next = [...order];
    next.splice(to,0,...next.splice(from,1));
    change(next);
  };
  return <div className="space-y-2">
    <div className="flex flex-wrap gap-2">
      {addons.map(a => <label key={a.name} className="flex min-w-0 items-center gap-2 rounded-lg border border-line px-3 py-2 text-sm">
        <Input type="checkbox" aria-label={"启用附加策略 " + a.name} checked={order.includes(a.name)} disabled={disabled}
          onChange={e => change(e.target.checked ? [...order,a.name] : order.filter(n => n !== a.name))} />
        <span className="wrap-anywhere">{a.name}</span>
      </label>)}
    </div>
    <p className="text-xs text-secondary wrap-anywhere">执行顺序 · {[title,...order].join(" → ")}</p>
    {order.map((name,i) => {
      const a = addons.find(row => row.name === name);
      if (!a) return null;
      return <div key={name} draggable={!disabled && order.length > 1}
        onDragStart={e => {dragging.current=i; e.dataTransfer.setData("text/plain",name);}}
        onDragOver={e => e.preventDefault()} onDragEnd={() => {dragging.current=null;}}
        onDrop={e => {e.preventDefault(); if (dragging.current !== null) move(dragging.current,i); dragging.current=null;}}
        className="flex items-center gap-2 rounded-lg bg-subtle p-2 text-xs">
        {order.length > 1 && <GripVertical size={16} className="shrink-0 cursor-grab text-muted" />}
        <span className="min-w-0 grow wrap-anywhere">{i+1}. {name} · {a.file && a.folder ? "文件和目录" : a.file ? "文件" : "目录"} · <code className="whitespace-pre-wrap">{a.position==="PREFIX" ? a.text+a.separator+"原名" : "原名"+a.separator+a.text}</code></span>
        {order.length > 1 && <>
          <Button type="button" variant="ghost" size="sm" aria-label={"上移 "+name} disabled={disabled || i===0} onClick={() => move(i,i-1)}><ArrowUp size={15}/></Button>
          <Button type="button" variant="ghost" size="sm" aria-label={"下移 "+name} disabled={disabled || i===order.length-1} onClick={() => move(i,i+1)}><ArrowDown size={15}/></Button>
        </>}
      </div>;
    })}
  </div>;
}

export function AddonEditor({config, change, sources, onEditing}: {
  onEditing:(active:boolean)=>void;
  config:OrganizerConfig; change:(patch:Partial<OrganizerConfig>)=>void; sources:OrganizerRule[];
}) {
  const addons=config.addons ?? [];
  const order=config.addon_order ?? [];
  const copies=sources.flatMap(r => (r.config.addons ?? []).map(addon => ({rule:r.name,addon})));
  const [editing,setDraft]=useState<{index:number; value:NamingAddon}>();
  function setEditing(next: typeof editing) {
    setDraft(next);
    onEditing(!!next);
  }
  const exists=(name:string) => addons.some((a,i) => i!==editing?.index && a.name.normalize().toLowerCase()===name.normalize().toLowerCase());
  const add=(a:NamingAddon) => change({addons:[...addons,a],addon_order:[...order,a.name]});
  const value=editing?.value;
  const patch=(p:Partial<NamingAddon>) => editing && setEditing({...editing,value:{...editing.value,...p}});
  return <section className="space-y-3 rounded-lg border border-line p-3" aria-label="附加策略">
    <h4 className="text-sm font-medium text-ink">附加策略</h4>
    <p className="text-xs text-secondary">勾选并排序，随主策略保存默认组合。标记自动去重，匹配的字幕跟随视频改名。</p>
    {!!addons.length && <AddonOrder addons={addons} order={order} change={names => change({addon_order:names})} title="主策略" disabled={!!editing} />}
    {!editing && <div className="flex flex-wrap gap-2">
      {addons.length < 16 && <>
        {!exists("LTX") && <Button type="button" size="sm" variant="secondary" onClick={() => add(ltx)}>添加 LTX 后缀</Button>}
        <Button type="button" size="sm" variant="secondary" onClick={() => setEditing({index:-1,value:{...ltx,name:"",text:""}})}>自定义附加策略</Button>
        {!!copies.length && <Select aria-label="复制附加策略" value="" onChange={e => {if (e.target.value) add(copies[Number(e.target.value)].addon);}}>
          <option value="">从其他主策略复制…</option>
          {copies.map(({rule,addon},i) => <option key={i} value={i} disabled={exists(addon.name)}>{rule} · {addon.name}</option>)}
        </Select>}
      </>}
      {addons.map((a,index) => <Button key={a.name} type="button" variant="ghost" size="sm" onClick={() => setEditing({index,value:a})}>编辑 {a.name}</Button>)}
    </div>}
    {editing && value && <div className="space-y-3">
      <FieldGrid>
        <Field><span>附加策略名称</span><Input required value={value.name} onChange={e => patch({name:e.target.value})}/></Field>
        <Field><span>标记位置</span><Select value={value.position} onChange={e => patch({position:e.target.value as NamingAddon["position"]})}>
          <option value="PREFIX">追加前缀</option><option value="SUFFIX">追加后缀</option>
        </Select></Field>
        <Field><span>标记内容</span><Input required value={value.text} onChange={e => patch({text:e.target.value})}/></Field>
        <Field><span>分隔符</span><Input placeholder="留空直接拼接" value={value.separator} onChange={e => patch({separator:e.target.value})}/></Field>
      </FieldGrid>
      <div className="flex flex-wrap gap-3 text-sm">
        <label className="flex items-center gap-2"><Input type="checkbox" checked={value.file} onChange={e=>patch({file:e.target.checked})}/>文件名</label>
        <label className="flex items-center gap-2"><Input type="checkbox" checked={value.folder} onChange={e=>patch({folder:e.target.checked})}/>文件夹名</label>
      </div>
      {exists(value.name) && <p role="alert" className="text-xs text-danger">附加策略名称已存在</p>}
      <div className="flex flex-wrap gap-2">
        <Button type="button" size="sm" disabled={!value.name.trim() || !value.text.trim() || exists(value.name) || !(value.file || value.folder)} onClick={() => {
          const old=addons[editing.index];
          if (old) change({addons:addons.map(a => a===old ? value : a),addon_order:order.map(n => n===old.name ? value.name : n)});
          else add(value);
          setEditing(undefined);
        }}>应用附加策略</Button>
        <Button type="button" size="sm" variant="ghost" onClick={() => setEditing(undefined)}>取消编辑</Button>
        {editing.index>=0 && <Button type="button" size="sm" variant="ghost" onClick={() => {
          change({addons:addons.filter((_,i)=>i!==editing.index),addon_order:order.filter(n=>n!==addons[editing.index].name)});
          setEditing(undefined);
        }}>移除附加策略</Button>}
      </div>
      <p className="text-xs text-muted">先点「应用附加策略」，再保存主策略。</p>
    </div>}
  </section>;
}
