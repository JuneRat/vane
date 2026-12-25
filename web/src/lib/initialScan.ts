import type { Task } from "../api";

// Ownership locks use has_records. A sample or a failed run is not a complete scan.
export function initialScanLabel(task: Task) {
  if (task.source_task_id || task.summary?.active_run) return "";
  switch (task.summary?.initial_scan) {
    case "complete": return "";
    case "sampled": return "子目录已扫描，可继续全目录扫描";
    case "failed": return "扫描未完成，请查看运行记录后重试";
    case "cancelled": return "扫描已取消，可重新选择范围";
    case "unconfirmed": return task.has_records ? "暂无完整扫描记录" : "待首次扫描";
    default: return task.has_records ? "" : "待首次扫描";
  }
}
