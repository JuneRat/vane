import { OutputRow } from "./OutputRow";
import { mappedRoots } from "../../lib/mappedRoots";
import { useState } from "react";
import { date, type MediaRefreshPage } from "../../api";
import { useConsole, usePageAction } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { ScopedScan } from "./EventSync";
import { Drawer } from "../ui/Drawer";
import { refreshStates, blockers } from "../../lib/mediaRefresh";
import type { Account, Server, Task } from "../../api";
import type { Open115Settings } from "./Open115AppIdInline";
import { href } from "../../lib/router";
import { toast } from "../ui/Toast";
import { Button, ButtonLink } from "../ui/Button";
import { ArrowRight, CheckCircle2 } from "lucide-react";

export function InitializationChecklist({
  nas, settings, accounts, servers = [], tasks, error,
}: {
  nas?: {ip:string|null; base:string; resolver_sources?:string[]; proxy_port:number};
  settings?: Open115Settings;
  accounts?: Account[];
  servers?: Server[];
  tasks?: Task[];
  error: string;
}) {
  if (error) return <p role="alert" className="text-sm text-warn wrap-anywhere">
    无法确认配置进度，请刷新重试。{error}
  </p>;
  if (!nas || !settings || !accounts || !tasks)
    return <p role="status" className="text-sm text-muted">正在检查入库配置…</p>;

  const active = accounts.filter(a => a.status === "ACTIVE");
  const connected = active.length > 0;
  const enabled = tasks.filter(t => !t.source_task_id && t.enabled && active.some(a => a.id === t.account_id));
  const task = enabled.find(t => t.has_records && !t.summary?.active_run) ?? enabled.find(t => t.summary?.active_run) ?? enabled[0];
  const targets = servers.filter(s => s.enabled && task && (task.summary?.bound_servers?.some(b => b.id === s.id)
    || (!task.summary?.bound_servers && s.bound_tasks?.includes(task.id))));
  const run = task?.summary?.active_run;
  const account = active.find(a => a.id === task?.account_id) ?? active[0];
  const create = new URLSearchParams({from:"setup"});
  if (active.length === 1) create.set("account_id", active[0].id);
  const steps = [
    {
      label: "网盘账号", done: connected,
      title: accounts.length ? "检查网盘授权" : settings.app_id ? "扫码连接 115 网盘" : "先配置 115 App ID",
      hint: accounts.length ? "请在账号详情中检查登录状态，必要时重新扫码。" :
        settings.app_id ? "添加网盘账号并扫码授权，之后就可以选择网盘目录。" : "在添加账号窗口中保存已获批的 App ID，然后扫码授权。",
      path: accounts.length ? "storage/sources" : "storage/sources?add=setup",
      action: accounts.length ? "查看账号" : settings.app_id ? "前往添加账号" : "配置 App ID",
    },
    {
      label: "选择目录", done: !!task,
      title: tasks.length ? "检查同步目录" : "选择网盘目录和本地输出位置",
      hint: tasks.length ? "请启用同步目录，并确认对应的网盘账号授权有效。" : "建议从小目录开始。默认生成 STRM 并下载字幕，无需连接媒体服务器。",
      path: tasks.length ? "tasks" : "tasks/new?" + create,
      action: tasks.length ? "查看任务" : "新建同步目录",
    },
    {
      label: "内部地址与来源", done: !!nas.ip,
      title: "确认 NAS 地址与允许取源的设备",
      hint: "填写将写入 STRM 的内部地址。暂未接入媒体服务器时可以留空来源列表，仅允许本机回环。",
      path: "settings/nas?from=setup", action: "确认 NAS 地址",
    },
    {
      label: "开始同步", done: !!task?.has_records && !run,
      title: task?.summary?.active_run ? "正在同步，查看入库进度" : `开始「${task?.name}」的首次扫描`,
      hint: "建议先运行目录自检，再手动选择扫描范围。完成后可查看样本和处理失败项。",
      path: run ? `activity/runs?run_id=${encodeURIComponent(run.id)}` : `tasks/${task?.id}/sync`,
      action: task?.summary?.active_run ? "查看进度" : "前往扫描",
    },
  ];
  const next = steps.find(step => !step.done);
  if (!next) {
    if (targets.length) return <PlaybackGuide key={task.id} task={task} servers={servers} targets={targets} nas={nas} />;
    return <section aria-label="同步结果" className="space-y-3 rounded-xl border border-line bg-surface p-5">
      <h2 className="font-semibold text-ink wrap-anywhere">「{task.name}」已有同步记录</h2>
      <p className="text-sm text-secondary">可将输出目录只读挂载给 Emby 和 Jellyfin。自动刷库、预热和客户端直放可稍后配置。</p>
      <div className="flex flex-wrap gap-2">
        <ButtonLink size="sm" href={href("activity/files",{task_id:task.id})}>查看文件样本</ButtonLink>
        <ButtonLink size="sm" variant="secondary" href={href("tasks/"+task.id+"/sync")}>查看请求与重试</ButtonLink>
        <ButtonLink size="sm" variant="ghost" href={href(servers.length ? "tasks/"+task.id+"/media" : "media/servers/new?from=setup")}>按需连接媒体服务器</ButtonLink>
      </div>
    </section>;
  }
  const scan = next === steps[3] && !run;
  return (
    <section aria-label="初始化向导" className="overflow-hidden rounded-xl border border-accent-line bg-surface shadow-panel">
      <div className="flex flex-wrap items-center justify-between gap-4 bg-accent-soft/50 p-5 md:p-6">
        <div className="min-w-0 space-y-1.5">
          <p className="text-xs font-medium text-accent">首次入库 · 第 {steps.indexOf(next) + 1} 步，共 {steps.length} 步</p>
          {account && <p className="text-xs text-good wrap-anywhere">115 授权有效 · {account.name}</p>}
          <h2 className="text-xl font-semibold text-ink wrap-anywhere">{next.title}</h2>
          <p className="text-sm leading-relaxed text-secondary">{next.hint}</p>
        </div>
        {scan && <FirstScan key={task.id} task={task} />}
        <ButtonLink variant={scan ? "ghost" : "primary"} href={href(next.path)}>{next.action}<ArrowRight size={15} /></ButtonLink>
      </div>
      {task && !run && <SetupOutput key={JSON.stringify([task.id,task.local_root])} task={task} />}
      {scan && <ScanChecks task={task} targets={targets} base={nas.base} sources={nas.resolver_sources ?? []} />}
      <ol className="grid grid-cols-2 gap-3 border-t border-line px-5 py-4 md:grid-cols-4">
        {steps.map((step, i) => (
          <li key={step.label} aria-current={step === next ? "step" : undefined}
            className={`flex items-center gap-2 text-xs ${step === next ? "font-semibold text-accent" : "text-muted"}`}>
            {step.done ? <CheckCircle2 size={19} className="text-good" aria-label="已完成" /> :
              <span className={`grid size-5 place-items-center rounded-full ${step === next ? "bg-primary-bg text-primary-fg" : "bg-subtle"}`}>{i+1}</span>}
            {step.label}
          </li>
        ))}
      </ol>
    </section>
  );
}

function SetupOutput({task}: {task: Task}) {
  const {call} = useConsole();
  return <div className="px-5 pb-3">
    <OutputRow task={task} current call={call} />
    <p className="mt-1 text-xs text-muted">自检只在输出目录创建临时样本，验证写入、替换和清理。</p>
  </div>;
}

function ScanChecks({ task, targets, base, sources }: { task: Task; targets: Server[]; base: string; sources: string[] }) {
  return <div className="space-y-2 border-t border-line px-5 py-4 text-sm wrap-anywhere">
    <p>网盘来源 <code>{task.remote_root_path}</code></p>
    <p>媒体服务器 → STRM 解析地址 <code>{base}</code></p>
    <p>允许取源 · {sources.length ? sources.join("、") : "仅本机回环"} · <a className="text-accent" href={href("settings/nas?from=setup")}>修改来源</a></p>
    {targets.map(server => {
      const paths = mappedRoots(server, task.local_root);
      return <div key={server.id} className="flex flex-wrap items-center gap-2">
        <strong>{server.name}</strong>
        <span>Vane → 媒体服务 <code>{server.upstream_url}</code></span>
        {paths.length === 1 ? <span>预计读取 <code>{paths[0]}</code></span> :
          <span className="text-warn">{paths.length ? "存在多个候选目录，请核对挂载" : "未找到匹配的路径映射"}</span>}
        <a href={href("media/servers/" + server.id)}>核对映射</a>
        <a href={href("settings/diagnostics", { task_id: task.id, media_server_id: server.id })}>检查目录与连接</a>
      </div>;
    })}
    {!!targets.length && <p className="text-xs text-muted">以上路径按配置推算。请确认两端挂载同一目录。播放检查需要已入库样本。</p>}
  </div>;
}

function FirstScan({task}: {task: Task}) {
  const {call} = useConsole();
  const {act} = usePageAction(async () => {});
  const [open, setOpen] = useState(false);
  const [directory, setDirectory] = useState("");
  return <>
    <Button onClick={() => setOpen(true)}>选择目录并首次扫描</Button>
    {open && <Drawer title={`首次扫描 · ${task.name}`} onClose={() => setOpen(false)}>
      <ScopedScan task={task} call={call} act={act} directory={directory} setDirectory={setDirectory} />
    </Drawer>}
  </>;
}

const playbackGuideDismissKey = "vane_hide_playback_guide";

function readDismissed() {
  try {
    return localStorage.getItem(playbackGuideDismissKey) === "1";
  } catch {
    return false;
  }
}

function PlaybackGuide({task, servers, targets, nas}: {
  task: Task; servers: Server[]; targets: Server[]; nas: {ip:string|null; proxy_port:number; base:string};
}) {
  const {call, seconds} = useConsole();
  const [dismissed, setDismissed] = useState(readDismissed);
  const refresh = usePollingQuery<MediaRefreshPage>(
    call,
    dismissed ? null : `/api/v1/sync-tasks/${task.id}/media-refresh`,
    seconds,
  );
  const toggleDismiss = (next: boolean) => {
    setDismissed(next);
    try {
      if (next) localStorage.setItem(playbackGuideDismissKey, "1");
      else localStorage.removeItem(playbackGuideDismissKey);
    } catch {
      /* storage may be blocked */
    }
  };
  if (dismissed) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-surface px-4 py-2 text-xs text-muted">
        <span>已收起首次试播向导（随时可在「播放与诊断 → 链路自检」复查）。</span>
        <Button size="sm" variant="ghost" onClick={() => toggleDismiss(false)}>
          重新展开向导
        </Button>
      </div>
    );
  }
  return (
    <section className="rounded-xl border border-line bg-surface p-4 text-sm">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0">
          <h2 className="font-semibold wrap-anywhere">试播「{task.name}」</h2>
          <p className="mt-1 text-secondary">先在媒体库确认影片已被发现，再用客户端连接播放入口。实际播放仍需在客户端验证。</p>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <ButtonLink size="sm" variant="ghost" href={href(`tasks/${task.id}/media`)}>查看刷新状态</ButtonLink>
          <Button size="sm" variant="ghost" onClick={() => toggleDismiss(true)}>已完成试播，收起</Button>
        </div>
      </div>
      {targets.map(server => {
        const item = refresh.data?.items.find(row => row.media_server_id === server.id);
        const shadowed = servers.some(s => s.enabled && s.route_host === nas.ip);
        const port = server.listen_port ?? nas.proxy_port;
        const url = server.route_host
          ? `http://${server.route_host}${server.listen_port && server.listen_port !== 80 ? `:${server.listen_port}` : ""}`
          : nas.ip && !shadowed && port
            ? `http://${nas.ip.includes(":") ? `[${nas.ip}]` : nas.ip}:${port}`
            : null;
        return <div key={server.id} className="mt-2 flex flex-wrap items-center gap-2 border-t border-line pt-2">
          <strong className="wrap-anywhere">{server.name}</strong>
          <div className="w-full text-xs text-secondary">
            {refresh.error ? "无法读取刷新状态，请打开刷新详情重试。" : item ? <>
              <span className="font-medium">自动刷库 · {refreshStates[item.state].label}</span>
              <p>{refreshStates[item.state].help}</p>
              {item.blocked_by.map(reason => <p className="text-warn" key={reason}>{blockers[reason]}</p>)}
              {item.state === "retry" && item.next_attempt_at && !item.blocked_by.length &&
                <p>最早重试时间 {date(item.next_attempt_at)}</p>}
              {(item.state === "rejected" || item.blocked_by.includes("invalid_configuration") || item.blocked_by.includes("server_disabled")) &&
                <a href={href(`media/servers/${server.id}`)}>检查服务器连接与密钥</a>}
            </> : !refresh.data ? "正在读取刷新状态…" : refresh.data.next ? "请在刷新详情中翻页查看此服务器。" : "尚未获取该服务器的刷新记录。"}
          </div>
          <details className="w-full text-xs text-secondary wrap-anywhere">
            <summary className="cursor-pointer">核对访问方向与挂载</summary>
            <p>Vane → {server.name} <code>{server.upstream_url}</code></p>
            <p>{server.name} → STRM 解析地址 <code>{nas.base}</code></p>
            <p>Vane 写入 <code>{task.local_root}</code>，{server.name} 预计读取 {mappedRoots(server, task.local_root).join(" 或 ") || "未知，请核对路径映射"}</p>
            <p>客户端 → Vane 播放入口。请使用实际对外域名和端口，避免直接连接上游。</p>
          </details>
          {url ? <>
            <span>客户端 → Vane</span>
            <code className="select-all wrap-anywhere">{url}</code>
            <Button size="sm" variant="secondary" onClick={async () => {
              try { await navigator.clipboard.writeText(url); toast("已复制播放入口"); }
              catch { toast("浏览器限制复制，请选中地址手动复制。", true); }
            }}>复制播放入口</Button>
            <span className="text-xs text-muted">按同端口映射显示，改过映射请使用宿主播放端口。</span>
          </> : <ButtonLink variant="ghost" href={href(`media/servers/${server.id}`)}>核对播放域名和端口</ButtonLink>}
          <ButtonLink variant="ghost" href={href("settings/diagnostics", {task_id:task.id, media_server_id:server.id})}>检查播放连接</ButtonLink>
        </div>;
      })}
    </section>);
}
