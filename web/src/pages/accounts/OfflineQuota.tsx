import { useState } from "react";
import type { Account } from "../../api";
import { useConsole } from "../../lib/console";
import { date } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Button } from "../../components/ui/Button";

type Counts = { count: string | null; used: string | null; surplus: string | null };
type Snapshot = {
  quota: null | Counts & {
    package: (Counts & {
      name: string | null;
      expire_info: { surplus: string | null; expires_at: string | null }[];
    })[];
  };
  updated_at: string | null;
  error: string | null;
};

const count = (value: string | null | undefined) => value != null && /^\d+$/.test(value) ? `${value} 次` : "未知";

function Counters({ quota }: { quota: Counts | null | undefined }) {
  return <dl className="grid grid-cols-3 gap-3 text-sm">
    {([["总额度", quota?.count], ["已用", quota?.used], ["剩余", quota?.surplus]] as const).map(([label, value]) => <div key={label} className="min-w-0">
      <dt className="text-xs text-muted">{label}</dt><dd className="mt-1 wrap-anywhere font-medium">{count(value)}</dd>
    </div>)}
  </dl>;
}

export function OfflineQuota({ account }: { account: Account }) {
  const { call } = useConsole();
  const path = `/api/v1/accounts/${account.id}/offline-quota`;
  const query = usePollingQuery<Snapshot>(call, path);
  const [busy, setBusy] = useState(false), [error, setError] = useState("");
  const quota = query.data?.quota;
  return <section aria-label="115 云下载配额" className="space-y-3 border-t border-line pt-4">
    <div>
      <h3 className="text-sm font-semibold">115 云下载配额</h3>
      <p className="mt-1 text-xs text-muted">云下载任务额度，独立于存储空间和 Vane 接口请求限额。</p>
    </div>
    {query.loading && !query.data && <p className="text-xs text-muted">正在读取云下载配额…</p>}
    <Counters quota={quota} />
    {!!quota?.package.length && <details className="rounded-lg border border-line p-3">
      <summary className="cursor-pointer text-xs font-medium">套餐与到期明细（{quota.package.length}）</summary>
      <div className="mt-3 max-h-72 space-y-4 overflow-y-auto">
        {quota.package.map((pkg, index) => <div key={index} className="space-y-2">
          <p className="wrap-anywhere text-sm font-medium">{pkg.name || "未命名配额"}</p>
          <Counters quota={pkg} />
          {pkg.expire_info.length ? <ul className="space-y-1 text-xs text-muted">
            {pkg.expire_info.map((expiry, i) => <li key={i} className="wrap-anywhere">剩余 {count(expiry.surplus)} · {expiry.expires_at ? `${date(expiry.expires_at)} 到期` : "到期时间未知"}</li>)}
          </ul> : <p className="text-xs text-muted">115 未返回到期明细</p>}
        </div>)}
      </div>
    </details>}
    {quota && !quota.package.length && <p className="text-xs text-muted">115 未返回套餐明细</p>}
    {(error || query.error || query.data?.error) && <p role="alert" className="text-xs text-warn">{error || query.error || query.data?.error}{quota && "；显示上次成功读取的配额"}</p>}
    <div className="flex flex-wrap items-center justify-between gap-2">
      <span className="text-xs text-muted">{query.data?.updated_at ? `更新于 ${date(query.data.updated_at)}` : "尚无配额快照"}</span>
      <Button type="button" variant="ghost" loading={busy || query.loading} disabled={account.status !== "ACTIVE"} onClick={async () => {
        setBusy(true); setError("");
        try { await call<Snapshot>(path, "POST"); await query.reload(); }
        catch (e) { setError(String(e)); }
        finally { setBusy(false); }
      }}>刷新云下载配额</Button>
    </div>
    <p className="text-xs text-muted">仅使用 OpenAPI 授权；事件 Cookie 失效不影响查询。独立缓存 5 分钟，手动刷新间隔至少 1 分钟。</p>
  </section>;
}
