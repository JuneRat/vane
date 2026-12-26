import { flushSync } from "react-dom";
import { useState } from "react";
import { Tabs, type TabItem } from "../../components/ui/Tabs";
import { driverOf } from "../../lib/drivers";
import type { Account } from "../../api";

const labels = {core:"核心配置", content:"同步内容", media:"媒体库", advanced:"同步与高级"};
export function useTaskTabs(initial: keyof typeof labels, changed: Record<keyof typeof labels, boolean>) {
  const [tab, setTab] = useState<string>(initial);
  const [visitedMedia, visit] = useState(initial === "media");
  const [visitedAdvanced, visitAdvanced] = useState(false);
  const items = Object.entries(labels).map(([id, label]): TabItem => [id, label,
    id !== tab && changed[id as keyof typeof labels] ?
      <span aria-hidden title="已修改" className="size-1.5 rounded-full bg-accent"/> : null]);
  function reveal(e: React.InvalidEvent<HTMLFormElement>) {
    const field = e.target as HTMLElement;
    if (e.currentTarget.querySelector("input:invalid,select:invalid,textarea:invalid") !== field) return;
    const panel = field.closest<HTMLElement>("[data-panel]")?.dataset.panel;
    if (panel) flushSync(() => setTab(panel));
    field.closest("details")?.setAttribute("open","");
  }
  const tabs = <Tabs label="目录配置" items={items} value={tab} onChange={id=>{
    if (id === "media") visit(true);
    if (id === "advanced") visitAdvanced(true);
    setTab(id);
  }}/>;
  return {tab,tabs,reveal,visitedMedia,visitedAdvanced,setTab};
}

export function EventReadiness({account}: {account?: Account}) {
  const ready = account?.status === "ACTIVE" && driverOf(account).capabilities.events &&
    account.events?.configured && account.events.enabled && !account.events.issue_code;
  return <p className="text-sm text-secondary">
    {ready ? "账号事件同步已就绪，启用后由网盘事件触发更新。" : "账号事件同步尚未就绪，可手动扫描或到网盘管理账号。"}
  </p>;
}
