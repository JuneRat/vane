import type { MediaRefreshBlocker, MediaRefreshState } from "../api";
import type { Tone } from "../components/ui/Badge";

export const jellyfinFirstScanHint =
  "建议先生成 STRM，再在 Jellyfin 中创建媒体库。首次入库后若看不到影片，请在 Jellyfin 中手动扫描一次媒体库，无需重新入库。";

export const refreshStates: Record<MediaRefreshState, { label: string; tone: Tone; help: string }> = {
  idle: { label: "暂无记录", tone: "neutral", help: "尚无刷新记录，下一次入库完成后会自动交接。" },
  pending: { label: "等待刷新", tone: "info", help: "正在等待合并入库更新或可用执行名额。" },
  sending: { label: "等待发送结果", tone: "info", help: "已登记发送，正在执行或等待结果；请稍后刷新状态。" },
  accepted: { label: "已受理", tone: "good", help: "媒体服务器已接受刷新请求，请在媒体库核对内容是否出现。" },
  retry: { label: "等待重试", tone: "warn", help: "媒体服务暂时不可用，系统会按退避期限继续尝试；其他实例独立处理。" },
  rejected: { label: "刷新被拒绝", tone: "danger", help: "请检查媒体服务器凭据、连接和媒体库绑定。此批次已停止，后续入库会生成新的刷新。" },
  unknown: { label: "结果未知", tone: "warn", help: "发送结果未能确认，请到 Emby/Jellyfin 核对内容；此批次不会自动重发。" },
};
export const blockers: Record<MediaRefreshBlocker, string> = {
  recovery_held: "恢复保护尚未解除，自动刷新暂停。",
  task_disabled: "任务已停用，启用后才能继续自动刷新。",
  server_disabled: "媒体实例已停用，启用后才能继续刷新。",
  invalid_configuration: "保存的媒体配置或库绑定无法验证，请检查配置。",
};
