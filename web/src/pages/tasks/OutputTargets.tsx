import { formatError } from "../../lib/format";
import { OutputPicker } from "./OutputPicker";
import { useState } from "react";
import type { Call, DiagnosticCheck, Task } from "../../api";
import { diagnosticStatuses, diagnosticTones } from "../../lib/labels";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Badge } from "../../components/ui/Badge";
import { Button, ButtonLink } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { Field, Input } from "../../components/ui/FormControls";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { href, navigate } from "../../lib/router";

export function OutputTargets({ task, call }: { task: Task; call: Call }) {
  const list = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const [name, setName] = useState("");
  const [root, setRoot] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const dirty = useUnsavedChanges(!!name || !!root);
  const source = task.source_task_id || task.id;
  const targets = list.data?.filter(t => t.source_task_id === source || t.id === source)
    .map(t => t.id === task.id ? task : t);
  return <Card title="STRM 输出目录" description="权限相同的媒体服务器可以共享当前目录。需要隔离时，请使用独立目录，并只向对应实例挂载该目录。">
    <div className="space-y-3">
      {list.error && <p role="alert" className="text-xs text-danger">{list.error}</p>}
      <p className="text-xs text-muted">目录自检仅在所选目录内创建临时样本，验证原子替换、冲突还原和清理。无需绑定媒体服务器。</p>
      {targets?.map(t => <OutputRow key={JSON.stringify([t.id, t.local_root])}
        task={t} current={t.id === task.id} call={call} />)}
      {!task.source_task_id && <details>
        <summary className="cursor-pointer text-sm text-accent">添加独立输出</summary>
        <form className="mt-3 space-y-3" onSubmit={async e => {
          e.preventDefault();
          if (busy) return;
          setBusy(true); setError("");
          try {
            const saved = await call<Task>("/api/v1/sync-tasks", "POST", {
              name: name.trim(), source_task_id: task.id, account_id: task.account_id,
              remote_root_id: task.remote_root_id, remote_root_path: task.remote_root_path,
              local_root: root.trim(), sync_options: { ...task.sync_options, download_images: false, download_subtitles: false, download_nfo: false },
              delete_budget: task.delete_budget, soft_delete_scans: task.soft_delete_scans,
            });
            dirty.current = false;
            navigate(`tasks/${saved.id}/media`);
          } catch (e) { setError(formatError(e)); } finally { setBusy(false); }
        }}>
          <p className="text-xs text-muted">沿用来源的视频筛选条件，默认只生成 STRM。新任务不继承媒体服务器绑定。创建后请单独选择实例，再对来源执行一次完整扫描。</p>
          <Field><span>输出名称</span><Input value={name} disabled={busy} required onChange={e => setName(e.target.value)} /></Field>
          <Field><span>独立输出路径</span><Input value={root} disabled={busy} required placeholder="/media/private" onChange={e => setRoot(e.target.value)} /></Field>
          <OutputPicker call={call} disabled={busy} onSelect={setRoot}/>
          {error && <p role="alert" className="text-xs text-danger wrap-anywhere">{error}</p>}
          <Button type="submit" disabled={!name.trim() || !root.trim()} loading={busy}>创建并选择媒体实例</Button>
        </form>
      </details>}
    </div>
  </Card>;
}

function OutputRow({ task, current, call }: { task: Task; current: boolean; call: Call }) {
  const [check, setCheck] = useState<DiagnosticCheck | null>(null);
  const { act, busy } = useAsyncAction(async () => {});
  function probe() {
    void act(async () => {
      setCheck(null);
      setCheck(await call<DiagnosticCheck>(
        "/api/v1/sync-tasks/" + task.id + "/diagnostics/filesystem", "POST",
        { expected_local_root: task.local_root },
      ));
    }, "");
  }
  return <div className="space-y-2 border-t border-line pt-3">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div className="min-w-0 text-sm wrap-anywhere">
        {task.name} · {task.source_task_id ? "独立输出" : "来源同步目录"}{!task.enabled && " · 已停用"}
        <p className="text-xs text-muted">{task.local_root} · {task.summary?.bound_servers?.map(s => s.name).join("、") || `已绑定 ${task.summary?.server_count || 0} 个实例`}</p>
      </div>
      <div className="flex flex-wrap gap-2">
        <Button type="button" size="sm" variant="secondary" loading={busy}
          aria-label={`目录自检 ${task.name}`} onClick={probe}>{busy ? "检查中…" : "目录自检"}</Button>
        {!current && <ButtonLink size="sm" variant="ghost" href={href(`tasks/${task.id}/media`)}>管理绑定</ButtonLink>}
      </div>
    </div>
    {check && <div role="status" className="space-y-1 text-xs wrap-anywhere">
      <Badge tone={diagnosticTones[check.status]}>{diagnosticStatuses[check.status]}</Badge>{" "}
      {check.detail}
      {check.advice && <p className="text-secondary">{check.advice}</p>}
    </div>}
  </div>;
}
