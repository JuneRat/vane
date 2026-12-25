import type { OfflineTask } from "../api";
import type { Tone } from "../components/ui/Badge";

export const downloadStatuses: Record<OfflineTask["status"], [string, Tone]> = {
  PENDING: ["等待分配", "neutral"],
  DOWNLOADING: ["下载中", "info"],
  COMPLETED: ["已完成", "good"],
  FAILED: ["失败", "danger"],
  UNKNOWN: ["状态未知", "warn"],
};

export const errors: Record<string, string> = {
  webhook_unauthorized: "任务专用调用凭据无效或已撤销",
  unauthorized: "管理员令牌已失效或已轮换，请重新输入",
  background_capacity: "后台容量已满，等待下次派发",
  task_busy: "任务正在处理，请稍后重试",
  task_disabled: "任务已停用，请确认后手动运行",
  reauth_required: "账号授权已失效，请重新扫码",
  account_has_tasks: "请先删除账号关联的任务",
  root_overlap: "根目录与已有任务重叠",
  ownership_locked: "已有运行或文件记录，账号与根目录已锁定",
  stale_selection: "选择的记录已变化，请刷新后重新选择",
  rate_limited: "请求过于频繁，请稍后重试",
  upstream_unavailable: "上游暂时不可用，请稍后重试",
  webhook_retired: "旧 Webhook 已退役，请使用任务专用持久入库请求",
};
export const accountStatuses: Record<string, string> = {
  ACTIVE: "正常",
  DISABLED: "已停用",
  REAUTH_REQUIRED: "需要重新授权",
};
export const breakerStates: Record<string, string> = {
  closed: "正常",
  open: "熔断中",
  half_open: "恢复探测",
};
export const accountTones = {
  ACTIVE: "good",
  DISABLED: "neutral",
  REAUTH_REQUIRED: "danger",
} as const;
export const runTones = {
  COMPLETED: "good", RUNNING: "info", PAUSED_COOLDOWN: "warn",
  DELETE_FROZEN: "warn", ABORTED_ERROR: "danger", CANCELLED: "neutral",
} as const;
export const fileTones = {
  ACTIVE: "good", WRITING: "info", MOVING: "info", DELETE_FROZEN: "warn",
  CONFLICT_CREATE: "danger", CONFLICT_MOVE: "danger", DELETED: "neutral",
} as const;
export const diagnosticTones = { PASS: "good", WARN: "warn", FAIL: "danger", SKIP: "neutral" } as const;
export const diagnosticStatuses = { PASS: "通过", WARN: "待确认", FAIL: "失败", SKIP: "未验证" } as const;
export const modes: Record<string, string> = {
  FULL: "手动扫描",
  INCREMENTAL: "增量同步",
  PATH_TRIGGER: "定点入库",
  EVENT: "事件核对",
  FILE_REPAIR: "文件修复",
};
export const alerts: Record<string, string> = {
  reauth_required: "需要重新授权",
  token_expiring: "授权即将到期",
  pending_deletes: "删除待审批",
  organizer_needs_review: "整理写入待核验",
  events_needs_review: "事件待核对",
  events_coverage_gap: "事件覆盖存在缺口",
  conflict_files: "文件存在冲突",
};

export const runStatuses: Record<string, string> = {
  RUNNING: "运行中",
  PAUSED_COOLDOWN: "冷却后续扫",
  COMPLETED: "已完成",
  CANCELLED: "已停止",
  ABORTED_ERROR: "异常中止",
  DELETE_FROZEN: "删除待审批",
};

export const fileStatuses: Record<string, string> = {
  ACTIVE: "已登记",
  WRITING: "待完成写入",
  MOVING: "待完成移动",
  CONFLICT_CREATE: "创建冲突",
  CONFLICT_MOVE: "移动冲突",
  DELETE_FROZEN: "删除待审批",
  DELETED: "已删除",
};
