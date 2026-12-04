import { useState } from "react";
import type { Account } from "../../api";
import { useConsole } from "../../lib/console";
import { date } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import { OfflineQuota } from "./OfflineQuota";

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

function bytes(value: string | null) {
  if (value === null || !/^\d+$/.test(value)) return "未知";
  const n = BigInt(value);
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
  let unit = 0, divisor = 1n;
  while (unit < units.length - 1 && n >= divisor * 1024n) { unit++; divisor *= 1024n; }
  return `${Number(n * 10n / divisor) / 10} ${units[unit]}`;
}

export function AccountProfile({ account }: { account: Account }) {
  const { call } = useConsole();
  const path = `/api/v1/accounts/${account.id}/profile`;
  const query = usePollingQuery<Snapshot>(call, path);
  const [busy, setBusy] = useState(false), [error, setError] = useState("");
  const user = query.data?.user;
  return <div className="space-y-4">
    <div className="flex items-center gap-3">
      <div aria-hidden="true" className="flex size-12 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-lg font-semibold text-accent">115</div>
      <div className="min-w-0 flex-1">
        <p className="wrap-anywhere text-base font-semibold">{user?.nickname || (query.loading ? "正在读取 115 资料…" : "115 未返回昵称")}</p>
        <p className="wrap-anywhere text-xs text-muted">115 UID · {user?.user_id || "未知"}</p>
      </div>
    </div>
    <div className="flex flex-wrap items-center gap-2">
      <Badge tone={user?.is_vip ? "good" : "neutral"}>{user?.vip_label || (user?.is_vip === true ? "VIP 会员" : user?.is_vip === false ? "普通会员" : "会员信息未知")}</Badge>
      {user?.vip_expires_at && <span className="text-xs text-muted">{user.is_vip ? "到期" : "已于"} {date(user.vip_expires_at)}{!user.is_vip && " 到期"}</span>}
    </div>
    <dl className="grid grid-cols-3 gap-3 text-sm">
      {[["已用空间", user?.used_bytes], ["总空间", user?.total_bytes], ["剩余空间", user?.remaining_bytes]].map(([label, value]) => <div key={label} className="min-w-0"><dt className="text-xs text-muted">{label}</dt><dd className="mt-1 wrap-anywhere font-medium">{bytes(value ?? null)}</dd></div>)}
    </dl>
    {(error || query.error || query.data?.error) && <p role="alert" className="text-xs text-warn">{error || query.error || query.data?.error}{user && "；显示上次成功读取的资料"}</p>}
    <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
      <span className="text-xs text-muted">{query.data?.updated_at ? `更新于 ${date(query.data.updated_at)}` : "尚无资料快照"}</span>
      <Button type="button" variant="ghost" loading={busy || query.loading} disabled={account.status !== "ACTIVE"} onClick={async () => {
        setBusy(true); setError("");
        try { await call<Snapshot>(path, "POST"); await query.reload(); }
        catch (e) { setError(String(e)); }
        finally { setBusy(false); }
      }}>刷新资料</Button>
    </div>
    <p className="text-xs text-muted">资料缓存 5 分钟，手动刷新间隔至少 1 分钟。</p>
    <OfflineQuota account={account} />
  </div>;
}
