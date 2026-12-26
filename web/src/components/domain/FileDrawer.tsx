import { TimelineStep } from "../ui/Timeline";
import { useState } from "react";
import { RefreshCw } from "lucide-react";
import { base, date, type Call, type ManagedFile, type ManagedFileDetail, type MediaRefreshPage, type Task } from "../../api";
import { submitManual } from "../../api/manual";
import { confirmAction } from "../ui/ConfirmDialog";
import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { bytes } from "../../lib/format";
import { fileStatuses as statuses, fileTones, runStatuses } from "../../lib/labels";
import { blockers, refreshStates } from "../../lib/mediaRefresh";
import { href, navigate } from "../../lib/router";
import { Drawer } from "../ui/Drawer";
import { Badge } from "../ui/Badge";
import { Button } from "../ui/Button";
import { DataList } from "../ui/DataList";

const localStates: Record<string, [string, string]> = {
  MATCHES: ["内容匹配", "本地文件与登记指纹一致。"],
  MISSING: ["本地缺失", "视频可补建 STRM；字幕、NFO、图片可选中重试下载。"],
  DIFFERENT: [
    "内容不一致",
    "可能已被外部程序修改。请核对并自行移开占位文件后重试，修复会保留非托管内容。",
  ],
  NOT_REGULAR: ["路径被占用", "该路径是目录、符号链接或其他特殊文件，请先处理占位。"],
  PRESENT_UNVERIFIED: [
    "存在（无法核验指纹）",
    "远端未提供内容指纹，不会覆盖无法确认归属的现有文件。",
  ],
  UNTRACKED: ["未持有本地路径", "创建冲突可在解除占位后重试；已删除记录仅供查询。"],
  UNAVAILABLE: ["无法检查", "检查本地根目录挂载、权限和路径中的符号链接。"],
  BUSY: ["暂未检查", "同步或运维操作正在占用任务，请稍后刷新详情。"],
};
const join = (root: string, rel: string) =>
  root.replace(/\/$/, "") + "/" + rel;


export type FileTarget = { id: string; taskId?: string } | { remoteId: string; taskId: string };

export function FileButton({ target, tasks }: { target: FileTarget; tasks?: Task[] }) {
  const [open,setOpen] = useState(false);
  return <>
    <Button size="sm" variant="secondary" onClick={() => setOpen(true)}>查看文件进度</Button>
    {open && <FileDrawer target={target} tasks={tasks} onClose={() => setOpen(false)} />}
  </>;
}

export function useFileRepair() {
  const { call, overview, refresh } = useConsole();
  const { act, busy } = useAsyncAction(refresh);
  const [uncertain, setUncertain] = useState(false);
  const blocked = busy || !overview || overview.recovery?.held || uncertain;
  function repair(files: ManagedFile[], action: "RETRY" | "REBUILD_STRM" | "CLEAN_STRM") {
    if (blocked || !files.length || files.some(f => f.task_id !== files[0].task_id ||
      !(action === "RETRY" ? f.can_retry : f.can_rebuild_strm))) return;
    const task_id = files[0].task_id;
    const source = location.hash;
    void act(async () => {
      if (action === "CLEAN_STRM" && (!await confirmAction(
        `确认清理本地「${files[0].local_rel_path}」？网盘文件 ID ${files[0].file_id}。将重新检查原目录。如果原目录已无该 ID 且未查到它仍存在，即使无法确认全盘删除，也会移除这条受管 STRM。不会删除网盘文件或其他输出。`,
        {ackLabel:"我已核对文件 ID 和本地路径，确认清理。"}
      ) || location.hash !== source)) return "";
      try {
        const {run_id} = await call<{run_id:string}>(base + "/sync-tasks/" + task_id + "/repair", "POST", {
          action, files: files.map(({ id, row_version }) => ({id,row_version})),
        });
        if (location.hash === source) navigate("activity/runs", {task_id, run_id});
      } catch (error) {
        setUncertain(true);
        throw error;
      }
    }, `已提交 ${files.length} 个文件${action === "RETRY" ? "重试" : action === "CLEAN_STRM" ? "清理" : "补建"}，请查看运行结果`);
  }
  function scan(task: Task, path: string) {
    if (blocked || !task.enabled || task.summary?.active_run) return;
    const directory = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "/";
    const scope = directory === "/" ? "整个同步目录" : "所在目录及子目录";
    const source = location.hash;
    void act(async () => {
      if (!await confirmAction(`同步${scope}「${task.name} · ${directory}」？这会扫描目录并更新本地文件。`)) return;
      if (location.hash !== source) return;
      const result = await submitManual(call, task.id, {mode:"FULL", directory});
      if (location.hash === source) navigate(`tasks/${task.id}/sync`, {request_id:result.request_id});
      return "指定目录扫描已受理";
    }, "");
  }
  return { repair, scan, blocked, uncertain };
}

export function FileDrawer({ target, tasks, onClose }: {
  target: FileTarget; tasks?: Task[]; onClose: () => void;
}) {
  const { call } = useConsole();
  const list = usePollingQuery<Task[]>(call, tasks ? null : base + "/sync-tasks");
  const [output, setOutput] = useState<FileTarget | null>(null);
  const selected = output ?? target;
  return <Drawer title="文件详情与进度" size="lg" onClose={onClose}>
    {list.error && <p role="alert">无法读取同步目录，暂不可修复。</p>}
    {output && <Button size="sm" variant="ghost" onClick={() => setOutput(null)}>返回原文件</Button>}
    <FileDetail key={JSON.stringify(selected)} target={selected} tasks={tasks ?? (list.error ? [] : list.data ?? [])} onOutput={setOutput} />
  </Drawer>;
}

function FileDetail({target,tasks,onOutput}: {
  target: FileTarget; tasks: Task[]; onOutput: (target: FileTarget) => void;
}) {
  const { call, overview } = useConsole();
  const { repair, scan, blocked, uncertain } = useFileRepair();
  const path = "id" in target
    ? base + "/media-files/" + encodeURIComponent(target.id)
    : base + "/media-files/by-remote?" + new URLSearchParams({task_id:target.taskId,file_id:target.remoteId});
  const {data:detail, error, loading, reload} = usePollingQuery<ManagedFileDetail>(call,path);
  const file = detail?.file;
  if (detail && (!file || detail.task?.id !== file.task_id || (target.taskId && target.taskId !== file.task_id) ||
    ("id" in target ? file.id !== target.id : file.file_id !== target.remoteId))) {
    return <p role="alert">文件与原记录不匹配，已停止处理。请返回原记录核对。</p>;
  }
  const current = tasks.find(t => t.id === file?.task_id);
  const editable = !!current?.enabled && !current.summary?.active_run && !blocked &&
    !["BUSY","UNAVAILABLE"].includes(detail?.local.state || "");
  const local = detail && localStates[detail.local.state];
  const rebuild = file?.can_rebuild_strm && detail?.local.state === "MISSING";

  return (
    <div role="region" aria-label="文件详情" className="space-y-5">
      {error && (
        <p role="alert" className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          无法读取该文件，请核对原记录。{error}
          <Button variant="ghost" size="sm" disabled={loading} onClick={() => void reload()}>重新读取</Button>
        </p>
      )}
      {loading && (
        <p className="text-xs text-muted">正在实时检查本地磁盘指纹…</p>
      )}
      {detail && file && (
        <>
          <div className="wrap-anywhere">
            <h3 className="font-semibold">{file.remote_rel_path.split("/").pop()}</h3>
            <p className="mt-1 text-xs text-secondary">{detail.task.name} · 最近网盘确认 {date(file.last_seen_at)}</p>
          </div>
          <div aria-label="影片追踪" role="region">
          <TimelineStep title="整理来源">
    <p>{detail.observation?.execution_id
      ? <a href={href("storage/organizer", {execution_id: detail.observation.execution_id})}>查看触发本次扫描的归档记录</a>
      : "最近扫描未关联归档记录"}</p>
    <p>最近扫描 · {detail.observation
      ? <a href={href("activity/runs",{run_id:detail.observation.run_id})}>{runStatuses[detail.observation.status] || detail.observation.status} · 查看运行详情</a>
      : <a href={href("tasks/" + detail.task.id + "/sync")}>暂无关联运行，查看同步记录</a>}</p>
          </TimelineStep>
          <TimelineStep title={file.category === "VIDEO" ? "本地 STRM 核验" : "本地文件核验"}>
          <div className="rounded-xl border border-line bg-subtle/40 p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Badge
                  tone={
                    detail.local.state === "MATCHES"
                      ? "good"
                      : detail.local.state === "MISSING" ||
                          detail.local.state === "DIFFERENT"
                        ? "warn"
                        : "neutral"
                  }
                  dot
                >
                  {local?.[0] ?? detail.local.state}
                </Badge>
                <Badge
                  tone={fileTones[file.status as keyof typeof fileTones] || "neutral"}
                >
                  {statuses[file.status] ?? file.status}
                </Badge>
              </div>
              <span className="font-mono text-[11px] text-muted">
                检查于 {date(detail.local.checked_at)}
              </span>
            </div>
            {local?.[1] && (
              <p className="mt-2 text-xs leading-relaxed text-secondary">
                {rebuild ? "本地 STRM 缺失，可单独补建这个文件。" : local[1]}
              </p>
            )}
          </div>

          {!!detail.same_path?.length && (
            <div className="space-y-1 text-sm wrap-anywhere">
              <p>同一网盘路径还有其他记录。同名文件可以共存，请先核对文件 ID。</p>
              {detail.same_path.map(other => (
                <button type="button" className="block text-left underline" key={other.id}
                  onClick={() => onOutput({id:other.id,taskId:file.task_id})}>
                  {other.local_rel_path ?? other.remote_rel_path} · {bytes(other.size_bytes)} · ID {other.file_id}
                </button>
              ))}
            </div>
          )}
          {current && !current.enabled && <p className="text-sm text-warn">同步目录已停用，暂不可修复。</p>}
          {overview?.recovery?.held && <p className="text-sm text-warn">维护或恢复保护中，暂不可修复。</p>}
          {current?.summary?.active_run && <a href={href("activity/runs",{run_id:current.summary.active_run.id})}>同步正在进行，查看进度</a>}
          {file.status === "DELETE_FROZEN" && <a href={href("activity/approvals",{task_id:file.task_id})}>前往删除审批</a>}
          {file.status.startsWith("CONFLICT_") && <p className="text-sm text-warn">请核对目标路径，移开占位文件后重新检查并重试。</p>}
          {uncertain && <p role="alert">未确认修复结果，请先<a href={href("activity/runs",{task_id:file.task_id})}>核对运行记录</a>，再重新打开详情。</p>}
          <div className="flex flex-wrap items-center gap-2">
            {file.can_rebuild_strm && !file.delete_protected && file.local_rel_path &&
              ["MATCHES","MISSING"].includes(detail.local.state) && (
              <Button size="sm" variant="secondary" disabled={!editable || loading || !!error}
                onClick={() => repair([file], "CLEAN_STRM")}>核对并清理失效 STRM</Button>
            )}
            {rebuild ? (
              <Button size="sm" disabled={!editable || loading || !!error}
                onClick={() => repair([file], "REBUILD_STRM")}>补建此 STRM</Button>
            ) : file.can_retry && (
              <Button size="sm" variant={file.status === "ACTIVE" ? "secondary" : "primary"}
                disabled={!editable || loading || !!error}
                onClick={() => repair([file], "RETRY")}>重试此文件</Button>
            )}
            <Button variant="secondary" size="sm" disabled={loading} onClick={() => void reload()}>
              <RefreshCw size={12} />重新检查本地
            </Button>
          </div>
          <DataList
            layout="wide"
            items={[
              [
                "网盘路径",
                <code key="r" className="font-mono text-xs wrap-anywhere">
                  {join(detail.task.remote_root_path, file.remote_rel_path)}
                </code>,
              ],
              [
                "本地路径",
                <code key="l" className="font-mono text-xs wrap-anywhere">
                  {file.local_rel_path
                    ? join(detail.task.local_root, file.local_rel_path)
                    : "未持有"}
                </code>,
              ],
              ...(file.pending_target_path
                ? [
                    [
                      "待移动目标",
                      <code key="p" className="font-mono text-xs wrap-anywhere">
                        {join(detail.task.local_root, file.pending_target_path)}
                      </code>,
                    ] as [string, React.ReactNode],
                  ]
                : []),
              ["远端大小", bytes(file.size_bytes)],
              ["删除保护", file.delete_protected ? "已开启（曾驳回）" : "未设置"],
            ]}
          />

          <details className="space-y-2 text-xs">
            <summary className="cursor-pointer py-2 font-medium">网盘文件技术详情</summary>
            <DataList layout="wide" items={[
              [
                "网盘文件 ID",
                <code key="id" className="font-mono text-xs wrap-anywhere">
                  {file.file_id}
                </code>,
              ],
              ["精确大小", `${file.size_bytes} B`],
              ["SHA1", <code key="s" className="font-mono text-xs wrap-anywhere">{file.sha1 ?? "未提供"}</code>],
              ["远端修改时间", date(file.remote_mtime)],
            ]} />
          </details>

          {current && file.status === "ACTIVE" && <Button variant="secondary" size="sm"
              disabled={!editable || loading || !!error}
              onClick={() => scan(current, file.remote_rel_path)}>
              {file.remote_rel_path.includes("/") ? "同步所在目录" : "同步整个根目录"}
          </Button>}
          </TimelineStep>
          {file.category === "VIDEO" && <VideoTrace tasks={tasks} detail={detail} call={call} onOutput={onOutput} />}
          </div>
        </>
      )}
    </div>
  );
}

function VideoTrace({ detail, call, tasks, onOutput }: { tasks: Task[]; detail: ManagedFileDetail; call: Call; onOutput: (target:FileTarget) => void }) {
  const { file, task } = detail;
  const current = tasks.find(t => t.id === file.task_id);
  const bound = current?.summary?.server_count !== "0";
  const refresh = usePollingQuery<MediaRefreshPage>(call, bound ? base + "/sync-tasks/" + task.id + "/media-refresh" : null);
  const bindings = href("tasks/" + task.id + "/media");
  const params = new URLSearchParams({category:"playback", q:"file="+file.id, limit:"5"});
  const logs = usePollingQuery<{items:{at:string; summary?:string; fields:Record<string,string>}[]}>(call, base + "/logs?" + params);
  const last = logs.data?.items.find(item=>item.fields.file===file.id);
  const siblings = current ? tasks.filter(t => t.id !== current.id &&
    t.account_id === current.account_id && (t.source_task_id || t.id) === (current.source_task_id || current.id)) : [];
  return <>
    {bound && (refresh.error || !refresh.data || !!refresh.data.items.length) && <TimelineStep title="媒体库刷新">
      <a href={bindings}>检查输出与绑定</a>
      {refresh.error ? <p className="text-warn">无法读取刷新记录。<Button variant="ghost" size="sm" onClick={() => void refresh.reload()}>重试读取</Button></p> : !refresh.data ? <p>正在读取刷新记录…</p>
        : refresh.data.items.map(item => <div key={item.media_server_id} className="space-y-1 border-l-2 border-line pl-3">
          <div className="flex flex-wrap items-center gap-2">
            <a className="wrap-anywhere" href={href("media/servers/" + item.media_server_id)}>{item.server_name}</a>
            <Badge tone={refreshStates[item.state].tone}>{refreshStates[item.state].label}</Badge>
          </div>
          <p>{refreshStates[item.state].help}</p>
          {item.sending_at && <p>发起于 {date(item.sending_at)}</p>}
          {item.state === "retry" && item.next_attempt_at && <p>预计重试 {date(item.next_attempt_at)}</p>}
          {item.blocked_by.map(reason => <p className="text-warn" key={reason}>{blockers[reason]}</p>)}
          {!!item.blocked_by.length && <a href={bindings}>刷新受阻，查看原因</a>}
        </div>)}
      {!!refresh.data?.items.length && <p>本片收录尚未确认，刷新回执仅代表同步目录的请求状态。</p>}
      {refresh.data?.next && <a href={bindings}>查看所有实例</a>}
    </TimelineStep>}
    <TimelineStep title="播放核验">
      <p>需在客户端确认实际播放。自检可核对媒体条目与 302 跳转。</p>
      {bound && !refresh.error && refresh.data?.items.map(item=><div key={item.media_server_id}>
            {file.status === "ACTIVE" && file.local_rel_path && <a href={href("settings/diagnostics", {
              task_id: task.id, media_server_id:item.media_server_id, sample_id:file.id,
            })}><span>{item.server_name} · </span><span>自检这部影片</span></a>}
      </div>)}
      <p>{logs.error ? "暂时无法读取播放日志" : !logs.data ? "正在读取播放日志…" : last ? date(last.at)+" · "+(last.summary || "有播放请求记录") : "近期未匹配到本片播放记录"}</p>
    {!!siblings.length && <section className="space-y-2">
      <h4 className="font-medium text-ink">同一网盘文件的其他输出</h4>
      {siblings.map(output => <Button key={output.id} size="sm" variant="secondary"
        onClick={() => onOutput({taskId:output.id, remoteId:file.file_id})}>
        {output.name} · 核对该输出
      </Button>)}
    </section>}

    <a className="block" href={href("activity/logs",{kind:"playback",q:"file="+file.id})}>查看本片播放日志</a>
    <a className="block" href={href("media/diagnostics", {task_id:task.id})}>查看该同步目录的播放失败记录</a>
    </TimelineStep>
  </>;
}
