import { Progress } from "../ui/Progress";
import { expiry, expiryTone } from "../../lib/format";
import { breakerStates } from "../../lib/labels";
import { useEffect, useState } from "react";
import { date, type Account } from "../../api";
export function QuotaMeter({ a }: { a: Account }) {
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
  return (
    <div className="grid grid-cols-1 items-center gap-2.5 border-b border-line py-4 last:border-0 md:grid-cols-2 md:gap-[18px] lg:grid-cols-[1.2fr_1fr_1fr_1fr]">
      <div>
        <strong>{a.name}</strong>
        <small
          className={
            "block font-normal wrap-anywhere text-xs " +
            expiryTone(a.refresh_token_expires_at)
          }
        >
          Refresh Token {expiry(a.refresh_token_expires_at)}
        </small>
      </div>
      {(["minute", "hour"] as const).map((k, i) => {
        const max = a.limits[i ? "qph" : "qpm"],
          used = snap?.windows?.[k] ?? 0;
        return (
          <div key={k}>
            <small className="block font-normal wrap-anywhere text-xs text-muted">
              {i ? "小时" : "分钟"}配额　{used} / {max}
            </small>
            <Progress max={max} value={used} />
          </div>
        );
      })}
      <div>
        {["sync", "playback"].map((k) => {
          const breaker = snap?.breakers?.[k],
            state = breaker?.state;
          return (
            <small
              className="block font-normal wrap-anywhere text-xs text-muted"
              key={k}
            >
              {k === "sync" ? "同步" : "播放"} ·{" "}
              {breakerStates[state?.toLowerCase() ?? ""] ?? state ?? "尚无采样"}{" "}
              {breaker && "× " + breaker.effective_factor.toFixed(2)}
            </small>
          );
        })}
      </div>
      {(["sync", "playback", "refresh"] as const).map((k) => {
        const until = q[`${k}_cooldown_until`];
        return until && Date.parse(until) > now ? (
          <small
            className="block font-normal wrap-anywhere text-xs text-muted"
            key={k}
          >
            {{ sync: "同步", playback: "播放", refresh: "授权刷新" }[k]} 冷却至{" "}
            {date(until)}
          </small>
        ) : null;
      })}
    </div>
  );
}
