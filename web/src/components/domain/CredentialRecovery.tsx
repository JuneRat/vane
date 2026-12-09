import { useState } from "react";
import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Button } from "../ui/Button";

type JournalList = { epoch: string; accounts: string[] };
type JournalReview = {
  review: {
    epoch: string; account_id: string;
    authorization_evidence: { user_id: string; token_version: string };
    observation: { sources: { name: string; expected_version: string; object: { size: string } }[] };
  };
  evidence_hash: string;
};
export function CredentialRecovery({ epoch }: { epoch: string }) {
  const { call, refresh } = useConsole();
  const { act, busy } = useAsyncAction(refresh);
  const query = usePollingQuery<JournalList>(call, "/api/v1/recovery/credentials", 0);
  const [review, setReview] = useState<JournalReview>();
  const [page, setPage] = useState(0);
  const accounts = query.data?.epoch === epoch ? query.data.accounts : [];
  return <div className="space-y-3 rounded border border-line p-3">
    <p>先为账号完成本次恢复期的同身份重新授权，再逐账号核验加密日志。核验保留原文件和凭据，后台仍受恢复保护。</p>
    <a className="text-brand underline" href="#/storage/sources">查看账号并重新授权</a>
    <Button disabled={busy || query.loading} onClick={() => {
      setReview(undefined); setPage(0); void act(query.reload, "凭据恢复记录已刷新");
    }}>刷新凭据恢复记录</Button>
    {query.error && <p role="alert">{query.error}</p>}
    {query.data && query.data.epoch !== epoch && <p role="alert">恢复代次已变化，请重新核验整体恢复状态</p>}
    {accounts.slice(page * 20, page * 20 + 20).map((id) => <div key={id} className="space-y-1 border-t border-line pt-2">
      <p className="wrap-anywhere">账号：{id}</p>
      <Button disabled={busy} aria-label={`核验凭据日志 ${id}`} onClick={() => void act(async () => {
        setReview(undefined);
        const result = await call<JournalReview>(`/api/v1/recovery/credentials/${id}/review`, "POST");
        if (result.review.account_id !== id || result.review.epoch !== epoch
          || !/^[0-9a-f]{64}$/.test(result.evidence_hash)
          || typeof result.review.authorization_evidence?.user_id !== "string"
          || typeof result.review.authorization_evidence?.token_version !== "string"
          || !Array.isArray(result.review.observation.sources)) {
          throw new Error("凭据日志核验结果不匹配，请刷新后重新核验");
        }
        setReview(result);
      }, "凭据日志只读核验已完成")}>核验凭据日志</Button>
    </div>)}
    {query.data?.epoch === epoch && accounts.length === 0 && <p>没有待核验账号，请重新核验整体恢复状态。</p>}
    <div className="flex gap-2">
      <Button disabled={busy || query.loading || page === 0} onClick={() => { setReview(undefined); setPage(page - 1); }}>上一页凭据记录</Button>
      <Button disabled={busy || query.loading || (page + 1) * 20 >= accounts.length} onClick={() => { setReview(undefined); setPage(page + 1); }}>下一页凭据记录</Button>
    </div>
    {review && <div role="status" className="space-y-2 border-t border-line pt-2">
      <p className="wrap-anywhere">当前身份：{review.review.authorization_evidence.user_id}；本次授权版本：{review.review.authorization_evidence.token_version}</p>
      {review.review.observation.sources.map((s) => <p key={s.name} className="wrap-anywhere">日志：{s.name}；原输入版本：{s.expected_version}；加密大小：{s.object.size} 字节</p>)}
      <p>只读核验已完成。原日志仍保留并阻断开放，请保持恢复保护。</p>
    </div>}
  </div>;
}
