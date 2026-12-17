export const date = (s: string | null) =>
  s ? new Date(s).toLocaleString("zh-CN", { hour12: false }) : "—";
export function duration(seconds: number | undefined) {
  if (seconds === undefined || !Number.isFinite(seconds) || seconds < 0) return "—";
  const total = Math.floor(seconds);
  return `${Math.floor(total / 86400)} 天 ${Math.floor(total / 3600) % 24} 小时 ${Math.floor(total / 60) % 60} 分 ${total % 60} 秒`;
}
export function bytes(value: string | null) {
  if (value === null || !/^\d+$/.test(value)) return "未知";
  const n = BigInt(value);
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
  let unit = 0, divisor = 1n;
  while (unit < units.length - 1 && n >= divisor * 1024n) { unit++; divisor *= 1024n; }
  return `${Number(n * 10n / divisor) / 10} ${units[unit]}`;
}
export function expiry(s: string) {
  const days = Math.ceil((Date.parse(s) - Date.now()) / 86400000);
  return days <= 0
    ? "已过期"
    : days <= 30
      ? `即将过期（剩 ${days} 天）`
      : `剩余 ${days} 天`;
}

export function expiryTone(s: string) {
  const left = Date.parse(s) - Date.now();
  return left <= 0
    ? "text-danger"
    : left <= 30 * 86400000
      ? "text-warn"
      : "text-muted";
}

export function formatError(error: unknown): string {
  if (error instanceof Error) {
    if (error.name === "TimeoutError") return "请求超时，请先核对操作结果。";
    if (error.name === "AbortError") return "请求已中断，请核对当前状态。";
    if (error instanceof TypeError && /fetch|network|load failed/i.test(error.message))
      return "网络连接中断，请检查连接并核对操作结果。";
    return error.message || "操作未完成，请检查服务状态。";
  }
  return typeof error === "string" ? error : "操作未完成，请检查服务状态。";
}
