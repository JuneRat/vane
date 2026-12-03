export const date = (s: string | null) =>
  s ? new Date(s).toLocaleString("zh-CN", { hour12: false }) : "—";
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
