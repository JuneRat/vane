import { Progress } from "../ui/Progress";
import { Badge } from "../ui/Badge";
import { expiry, expiryTone } from "../../lib/format";
import { breakerStates } from "../../lib/labels";
import { useEffect, useState } from "react";
import { date, type Account } from "../../api";

export function QuotaMeter({ a, compact = false }: { a: Account; compact?: boolean }) {
  const q = a.quota_state,
    snap = q.window_snapshot;
  const [tick, setTick] = useState(0);
  const now = Date.now();
  useEffect(() => {
    const next = Math.min(
      ...[
        q.sync_cooldown_until,
        q.refresh_cooldown_until,
        q.playback_cooldown_until,
      ]
        .map((t) => (t ? Date.parse(t) : NaN))
        .filter((t) => t > Date.now()),
    );
    if (!Number.isFinite(next)) return;
    const timer = setTimeout(
      () => setTick((n) => n + 1),
      Math.min(2147483647, Math.max(1, next - Date.now())),
    );
    return () => clearTimeout(timer);
  }, [q, tick]);

  const cooldowns = (["sync", "playback", "refresh"] as const)
    .map((k) => {
      const until = q[`${k}_cooldown_until`];
      return until && Date.parse(until) > now ? { k, until } : null;
    })
    .filter((x): x is { k: "sync" | "playback" | "refresh"; until: string } => !!x);

  return (
    <div className="space-y-3 border-b border-line py-3.5 first:pt-0 last:border-0 last:pb-0">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <span className="text-[13px] font-semibold text-ink">{a.name}</span>
          <span className={`ml-2 text-xs ${expiryTone(a.refresh_token_expires_at)}`}>
            OpenAPI {expiry(a.refresh_token_expires_at)}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {(["sync", "playback"] as const).map((k) => {
            const breaker = snap?.breakers?.[k];
            const state = breaker?.state?.toLowerCase() ?? "";
            const tone =
              state === "open"
                ? "danger"
                : state === "half_open"
                  ? "warn"
                  : state === "closed"
                    ? "good"
                    : "neutral";
            return (
              <Badge key={k} tone={tone} dot>
                {k === "sync" ? "同步" : "播放"}·
                {breakerStates[state] ?? (breaker?.state || "空闲")}
                {breaker ? ` ×${breaker.effective_factor.toFixed(2)}` : ""}
              </Badge>
            );
          })}
        </div>
      </div>

      <div className={`grid gap-3 ${compact ? "grid-cols-2" : "grid-cols-1 sm:grid-cols-2"}`}>
        {(["minute", "hour"] as const).map((k, i) => {
          const max = a.limits[i ? "qph" : "qpm"],
            used = snap?.windows?.[k] ?? 0;
          const pct = max > 0 ? used / max : 0;
          const tone = pct >= 0.9 ? "danger" : pct >= 0.7 ? "warn" : "accent";
          return (
            <div key={k} className="space-y-1.5">
              <div className="flex items-center justify-between text-[11px] text-muted">
                <span>{i ? "小时配额" : "分钟配额"}</span>
                <span className="font-mono tabular-nums text-secondary">
                  {used} / {max}
                </span>
              </div>
              <Progress max={max} value={used} tone={tone} />
            </div>
          );
        })}
      </div>

      {cooldowns.length > 0 && (
        <div className="flex flex-wrap gap-2">
          {cooldowns.map(({ k, until }) => (
            <Badge key={k} tone="warn">
              {{ sync: "同步", playback: "播放", refresh: "刷新" }[k]}冷却至 {date(until)}
            </Badge>
          ))}
        </div>
      )}
    </div>
  );
}
