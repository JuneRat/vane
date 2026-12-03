import { useState } from "react";
import type { Task, Thresholds } from "./api";

function Budget({ name, label, initial }: { name: string; label: string; initial: Thresholds }) {
  const [value, setValue] = useState({ max_count: String(initial.max_count), min_count: String(initial.min_count), percent: String(initial.percent) });
  return <fieldset className="budget">
    <legend>{label}删除预算</legend>
    <div className="fields">
      {([
        ["max_count", "数量上限", 4294967295],
        ["min_count", "比例规则起算数量", value.max_count || 0],
        ["percent", "比例阈值（%）", 100],
      ] as const).map(([key, title, max]) => <label key={key}>{label} · {title}
        <input required type="number" name={name + "_" + key} min={0} max={max} step={1}
          value={value[key]} onChange={(e) => setValue({ ...value, [key]: e.target.value })} />
      </label>)}
    </div>
    <small>待删数量超过 {value.max_count}，或超过 {value.min_count} 且占比大于 {value.percent}%，本次任务全部删除转为人工审批。</small>
  </fieldset>;
}

export function TaskSettings({ task }: { task?: Task }) {
  return <details className="advanced" onInvalidCapture={(e) => { e.currentTarget.open = true; }}>
    <summary>高级设置 · 删除保护与文件写入</summary>
    <p>仅完整且无错误的全量扫描推进缺失计数。视频与元数据任一预算超限，整批删除都会冻结待审。</p>
    <div className="fields">
      <label>连续缺失扫描次数
        <input required name="soft_delete_scans" type="number" min={1} max={2147483647} step={1} defaultValue={task?.soft_delete_scans ?? 2} />
      </label>
      <label>文件名单段上限（字节）
        <input required name="max_component_bytes" type="number" min={32} max={255} step={1} defaultValue={task?.max_component_bytes ?? 240} />
      </label>
    </div>
    <label className="check"><input name="fsync_files" type="checkbox" defaultChecked={task?.fsync_files ?? false} />每个文件写入后同步到磁盘</label>
    <small>逐文件同步提高落盘保证，也会增加磁盘写入开销。加密共享目录可按文件系统限制降低文件名长度。</small>
    <Budget name="video" label="视频" initial={task?.delete_budget?.video ?? { max_count: 50, min_count: 5, percent: 1 }} />
    <Budget name="meta" label="元数据" initial={task?.delete_budget?.meta ?? { max_count: 200, min_count: 20, percent: 5 }} />
  </details>;
}

export function taskSettings(f: FormData) {
  const budget = (name: string): Thresholds => ({
    max_count: Number(f.get(name + "_max_count")),
    min_count: Number(f.get(name + "_min_count")),
    percent: Number(f.get(name + "_percent")),
  });
  return {
    soft_delete_scans: Number(f.get("soft_delete_scans")),
    max_component_bytes: Number(f.get("max_component_bytes")),
    fsync_files: f.has("fsync_files"),
    delete_budget: { video: budget("video"), meta: budget("meta") },
  };
}
