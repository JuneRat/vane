import { driverOf } from "../../lib/drivers";
import { formatError } from "../../lib/format";
import { useState } from "react";
import type { Account } from "../../api";
import { useConsole } from "../../lib/console";
import { bytes, date } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import { RefreshCw } from "lucide-react";

type Snapshot = {
  user: null | {
    user_id: string;
    nickname: string | null;
    is_vip: boolean | null;
    vip_label: string | null;
    vip_expires_at: string | null;
    total_bytes: string | null;
    used_bytes: string | null;
    remaining_bytes: string | null;
  };
  updated_at: string | null;
  error: string | null;
};

export function AccountProfile({ account }: { account: Account }) {
  const { call } = useConsole();
  const path = `/api/v1/accounts/${account.id}/profile`;
  const query = usePollingQuery<Snapshot>(call, path);
  const [busy, setBusy] = useState(false),
    [error, setError] = useState("");
  const user = query.data?.user;

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-3">
          <div
            aria-hidden="true"
            className="flex size-10 shrink-0 items-center justify-center rounded-xl border border-accent-line bg-accent-soft font-mono text-sm font-bold text-accent"
          >
            {driverOf(account).shortName}
          </div>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <p className="text-sm font-semibold text-ink wrap-anywhere">
                {user?.nickname ||
                  (query.loading ? "正在读取账号资料…" : "未返回昵称")}
              </p>
              <Badge tone={user?.is_vip ? "good" : "neutral"}>
                {user?.vip_label ||
                  (user?.is_vip === true
                    ? "VIP 会员"
                    : user?.is_vip === false
                      ? "普通会员"
                      : "会员未知")}
              </Badge>
            </div>
            <p className="mt-0.5 font-mono text-[11px] text-muted wrap-anywhere">
              UID {user?.user_id || "—"}
              {user?.vip_expires_at &&
                ` · ${user.is_vip ? "到期" : "已过期"} ${date(user.vip_expires_at)}`}
            </p>
          </div>
        </div>
        <Button
          type="button"
          variant="secondary"
          size="sm"
          loading={busy || query.loading}
          disabled={account.status !== "ACTIVE"}
          onClick={async () => {
            setBusy(true);
            setError("");
            try {
              await call<Snapshot>(path, "POST");
              await query.reload();
            } catch (e) {
              setError(formatError(e));
            } finally {
              setBusy(false);
            }
          }}
        >
          <RefreshCw size={12} />
          刷新资料
        </Button>
      </div>

      <dl className="grid grid-cols-3 gap-2.5">
        {(
          [
            ["已用空间", user?.used_bytes],
            ["总空间", user?.total_bytes],
            ["剩余空间", user?.remaining_bytes],
          ] as const
        ).map(([label, value]) => (
          <div
            key={label}
            className="rounded-lg border border-line bg-subtle/40 px-3 py-2"
          >
            <dt className="text-[11px] text-muted">{label}</dt>
            <dd className="mt-1 font-mono text-sm font-semibold text-ink tabular-nums">
              {bytes(value ?? null)}
            </dd>
          </div>
        ))}
      </dl>

      {(error || query.error || query.data?.error) && (
        <p role="alert" className="text-xs text-warn">
          {error || query.error || query.data?.error}
          {user && "；显示上次快照"}
        </p>
      )}
      <p className="text-[11px] text-muted">
        {query.data?.updated_at
          ? `资料快照更新于 ${date(query.data.updated_at)}`
          : "尚无资料快照"}
        （缓存 5 分钟，手动刷新间隔 1 分钟）
      </p>
    </div>
  );
}

export function AccountSpace({ account }: { account: Account }) {
  const { call, spaces } = useConsole();
  const [result, setSnapshot] = useState<Snapshot>();
  const cached = spaces.get(account.id);
  const snapshot = result ?? (cached?.version === account.token_version && account.status === "ACTIVE"
    ? {user:{used_bytes:cached.used,total_bytes:cached.total},updated_at:cached.at} : undefined);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const user = snapshot?.user;
  return (
    <div className="flex flex-wrap items-center gap-2 text-xs text-secondary">
      {user?.used_bytes && user.total_bytes && (
        <span>已用 {bytes(user.used_bytes)} / {bytes(user.total_bytes)}
          {snapshot?.updated_at && ` · ${date(snapshot.updated_at)}`}
        </span>
      )}
      <Button size="sm" variant="ghost" loading={busy} disabled={account.status !== "ACTIVE"}
        onClick={async () => {
          if (busy) return;
          setBusy(true);
          setError("");
          try {
            const result = await call<Snapshot>(`/api/v1/accounts/${account.id}/profile`, "POST");
            if (result.user?.used_bytes && result.user.total_bytes) {
              spaces.set(account.id,{version:account.token_version,used:result.user.used_bytes,total:result.user.total_bytes,at:result.updated_at});
            }
            setSnapshot(result);
            if (result.error || !result.user?.total_bytes) setError(result.error || "暂无空间信息");
          } catch (e) {
            setError(formatError(e));
          } finally {
            setBusy(false);
          }
        }}>
        {snapshot ? "更新空间" : "查询空间"}
      </Button>
      {error && <span role="status">{error}</span>}
    </div>
  );
}
