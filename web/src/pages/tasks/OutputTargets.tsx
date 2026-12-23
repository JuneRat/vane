import { formatError } from "../../lib/format";
import { MetadataPreset } from "./TaskSettings";
import { OutputPicker } from "./OutputPicker";
import { useState } from "react";
import type { Call, Task } from "../../api";
import { OutputRow } from "../../components/domain/OutputRow";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { Field, Input } from "../../components/ui/FormControls";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useUnsavedChanges } from "../../hooks/useUnsavedChanges";
import { navigate } from "../../lib/router";

export function OutputTargets({ task, call }: { task: Task; call: Call }) {
  const list = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const [downloads, setDownloads] = useState({download_subtitles:true, download_images:false, download_nfo:false});
  const [name, setName] = useState("");
  const [root, setRoot] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const dirty = useUnsavedChanges(!!name || !!root || downloads.download_nfo || !downloads.download_subtitles);
  const source = task.source_task_id || task.id;
  const targets = list.data?.filter(t => t.source_task_id === source || t.id === source)
    .map(t => t.id === task.id ? task : t);
  return <Card title="STRM 输出目录" description="多台媒体服务器可以共用输出。需要不同内容或过滤规则时可添加独立输出。用户权限在媒体服务器中设置。">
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
              local_root: root.trim(), sync_options: { ...task.sync_options, ...downloads },
              delete_budget: task.delete_budget, soft_delete_scans: task.soft_delete_scans,
            });
            dirty.current = false;
            navigate(`tasks/${saved.id}/media`);
          } catch (e) { setError(formatError(e)); } finally { setBusy(false); }
        }}>
          <p className="text-xs text-muted">沿用来源的视频筛选条件，不继承服务器绑定。创建后对来源执行一次完整扫描。</p>
          <MetadataPreset value={downloads} onChange={setDownloads} />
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
