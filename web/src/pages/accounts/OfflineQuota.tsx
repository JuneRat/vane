import { formatError } from "../../lib/format";
import { useState } from "react";
import type { Account } from "../../api";
import { useConsole } from "../../lib/console";
import { date } from "../../lib/format";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Button } from "../../components/ui/Button";
import { RefreshCw } from "lucide-react";

type Counts = {
  count: string | null;
  used: string | null;
  surplus: string | null;
};
type Snapshot = {
  quota:
    | null
    | (Counts & {
        package: (Counts & {
          name: string | null;
          expire_info: {
            surplus: string | null;
            expires_at: string | null;
          }[];
        })[];
      });
  updated_at: string | null;
  error: string | null;
};

const count = (value: string | null | undefined) =>
  value != null && /^\d+$/.test(value) ? `${value} 次` : "未知";

function Counters({ quota }: { quota: Counts | null | undefined }) {
  return (
    <dl className="grid grid-cols-3 gap-2.5">
      {(
        [
          ["云下载总额度", quota?.count],
          ["已用", quota?.used],
          ["剩余", quota?.surplus],
        ] as const
      ).map(([label, value]) => (
        <div
          key={label}
          className="min-w-0 rounded-lg border border-line bg-subtle/40 px-3 py-2"
        >
          <dt className="text-[11px] text-muted">{label}</dt>
          <dd className="mt-1 font-mono text-sm font-semibold text-ink tabular-nums">
            {count(value)}
          </dd>
        </div>
      ))}
    </dl>
  );
}

export function OfflineQuota({
  account,
  standalone = false,
}: {
  account: Account;
  standalone?: boolean;
}) {
  const { call } = useConsole();
  const path = `/api/v1/accounts/${account.id}/offline-quota`;
  const query = usePollingQuery<Snapshot>(call, path);
  const [busy, setBusy] = useState(false),
    [error, setError] = useState("");
  const quota = query.data?.quota;

  return (
    <section
      aria-label="115 云下载配额"
      className={standalone ? "space-y-3" : "space-y-3 border-t border-line pt-4"}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h3 className="text-xs font-semibold text-ink">115 云下载配额</h3>
          <p className="text-[11px] text-muted">
            {query.data?.updated_at
              ? `更新于 ${date(query.data.updated_at)}`
              : "独立于网盘空间与接口限额"}
          </p>
        </div>
        <Button
          type="button"
          variant="ghost"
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
          刷新配额
        </Button>
      </div>

      {query.loading && !query.data ? (
        <p className="text-xs text-muted">正在读取云下载配额…</p>
      ) : (
        <Counters quota={quota} />
      )}

      {!!quota?.package.length && (
        <details className="rounded-lg border border-line px-3 py-2">
          <summary className="cursor-pointer text-xs font-medium text-secondary">
            套餐与到期明细（{quota.package.length}）
          </summary>
          <div className="mt-3 max-h-60 space-y-3 overflow-y-auto">
            {quota.package.map((pkg, index) => (
              <div key={index} className="space-y-2 border-t border-line pt-2 first:border-0 first:pt-0">
                <p className="text-xs font-medium text-ink wrap-anywhere">
                  {pkg.name || "未命名配额"}
                </p>
                <Counters quota={pkg} />
                {pkg.expire_info.length > 0 && (
                  <ul className="space-y-1 text-[11px] text-muted">
                    {pkg.expire_info.map((ex, i) => (
                      <li key={i} className="font-mono wrap-anywhere">
                        剩余 {count(ex.surplus)} ·{" "}
                        {ex.expires_at ? `${date(ex.expires_at)} 到期` : "到期未知"}
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            ))}
          </div>
        </details>
      )}

      {(error || query.error || query.data?.error) && (
        <p role="alert" className="text-xs text-warn">
          {error || query.error || query.data?.error}
          {quota && "；显示上次快照"}
        </p>
      )}
    </section>
  );
}
