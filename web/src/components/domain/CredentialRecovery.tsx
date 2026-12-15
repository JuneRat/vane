import { useState } from "react";
import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Button } from "../ui/Button";
import { confirmAction } from "../ui/ConfirmDialog";

type JournalRecord = {
  account_id: string; pending: boolean; preparation_id: string | null;
  completion_id: string | null; source_count: number; attempt_count: number;
};
type JournalList = { epoch: string; accounts: string[]; records: JournalRecord[] };
type Identity = { epoch: string; account_id: string; authorization_evidence: { user_id: string; token_version: string } };
type JournalReview = { review: Identity & { observation: { sources: { name: string; expected_version: string; object: { size: string } }[] } }; evidence_hash: string };
type Copy = { index: number; object: { size: string } | null };
type Layout = { sources: Copy[]; attempts: { attempt_id: string; copies: Copy[] }[] };
type ArchiveReview = { review: Identity & { preparation_id: string; completion_id?: string; layout: Layout }; evidence_hash: string; actions?: ("copy" | "complete")[] };
type Evidence = { phase: "prepare"; record: JournalRecord; result: JournalReview } | { phase: "copy" | "settle"; record: JournalRecord; result: ArchiveReview };
const action = "supersede_by_reauthorization";
const labels = { prepare: "登记归档准备", copy: "创建整套归档副本", complete: "确认归档完成", settle: "接续终态结算" };
const uuid = (value: unknown) => typeof value === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value) && value !== "00000000-0000-0000-0000-000000000000";
const hash = (value: unknown) => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
const decimal = (value: unknown) => typeof value === "string" && /^(0|[1-9][0-9]*)$/.test(value);
const validRecord = (r: JournalRecord) => r && uuid(r.account_id) && typeof r.pending === "boolean"
  && (r.preparation_id === null || uuid(r.preparation_id)) && (r.completion_id === null || (uuid(r.completion_id) && uuid(r.preparation_id)))
  && Number.isInteger(r.source_count) && r.source_count >= 0 && r.source_count <= 64
  && Number.isInteger(r.attempt_count) && r.attempt_count >= 0 && r.attempt_count <= 32;
function checkIdentity(result: { review: Identity; evidence_hash: string }, record: JournalRecord, epoch: string) {
  if (result.review?.account_id !== record.account_id || result.review.epoch !== epoch || !hash(result.evidence_hash)
    || !decimal(result.review.authorization_evidence?.user_id) || !decimal(result.review.authorization_evidence?.token_version)) {
    throw new Error("凭据日志核验结果不匹配，请刷新后重新核验");
  }
}
function checkLayout(layout: Layout) {
  const copies = (items: Copy[]) => Array.isArray(items) && items.length <= 64 && items.every((c, i) => c?.index === i && (c.object === null || decimal(c.object?.size)));
  return layout && copies(layout.sources) && Array.isArray(layout.attempts) && layout.attempts.length <= 32
    && layout.attempts.every((a) => uuid(a.attempt_id) && copies(a.copies) && a.copies.length === layout.sources.length);
}

export function CredentialRecovery({ epoch, onChanged }: { epoch: string; onChanged: () => void }) {
  const { call, refresh } = useConsole();
  const { act, busy } = useAsyncAction(refresh);
  const query = usePollingQuery<JournalList>(call, "/api/v1/recovery/credentials", 0);
  const [evidence, setEvidence] = useState<Evidence>();
  const [page, setPage] = useState(0);
  const valid = query.data?.epoch === epoch && Array.isArray(query.data.records) && query.data.records.length <= 8192 && query.data.records.every(validRecord);
  const records = valid ? query.data!.records : [];
  async function review(record: JournalRecord) {
    setEvidence(undefined);
    onChanged();
    const base = `/api/v1/recovery/credentials/${record.account_id}`;
    if (!record.preparation_id) {
      const result = await call<JournalReview>(`${base}/review`, "POST");
      checkIdentity(result, record, epoch);
      if (!Array.isArray(result.review.observation?.sources) || !result.review.observation.sources.length || result.review.observation.sources.length > 64
        || result.review.observation.sources.some((s) => typeof s.name !== "string" || !decimal(s.expected_version) || !decimal(s.object?.size))) {
        throw new Error("凭据日志来源不匹配，请刷新后重新核验");
      }
      setEvidence({ phase: "prepare", record, result });
    } else {
      const phase = record.completion_id ? "settle" : "copy";
      const result = await call<ArchiveReview>(`${base}/${phase === "settle" ? "settlement-review" : "copy-review"}`, "POST", phase === "settle" ? { preparation_id: record.preparation_id } : undefined);
      checkIdentity(result, record, epoch);
      if (result.review.preparation_id !== record.preparation_id || (phase === "settle" && result.review.completion_id !== record.completion_id)
        || !checkLayout(result.review.layout) || result.review.layout.sources.length !== record.source_count
        || (phase === "copy" && (!Array.isArray(result.actions) || result.actions.length > 1 || result.actions.some((a) => a !== "copy" && a !== "complete")))) {
        throw new Error("归档核验结果不匹配，请刷新后重新核验");
      }
      setEvidence({ phase, record, result });
    }
  }
  async function submit(phase: keyof typeof labels) {
    if (!evidence) return;
    const current = evidence;
    const effects = phase === "prepare" ? "保存本次准备，旧日志继续保留" : phase === "copy" ? "创建新的整套副本，保留所有旧文件与部分尝试" : phase === "complete" ? "保存完成回执并结算对应旧日志" : "核验已完成回执并结算对应旧日志";
    if (!await confirmAction(`确认${labels[phase]}？${effects}。使用本次同身份重新授权使旧记录退役；后台写入仍需单独核验开放。`, { ackLabel: "我已核对重新授权的账号身份，确认将旧凭据记录退役。" })) return;
    void act(async () => {
      setEvidence(undefined);
      onChanged();
      const body = { epoch: current.result.review.epoch, evidence_hash: current.result.evidence_hash, action, acknowledge_current_state: true,
        ...(phase === "settle" ? { preparation_id: current.record.preparation_id } : {}) };
      // A lost response may follow a committed receipt. Refresh the durable list
      // on either outcome; a new review is always required before another phase.
      try { await call(`/api/v1/recovery/credentials/${current.record.account_id}/${phase}`, "POST", body); }
      finally { await query.reload(); }
    }, `${labels[phase]}已受理，请重新核验下一阶段及整体恢复状态`);
  }
  return <div className="space-y-3 rounded border border-line p-3">
    <p>先为账号完成本次恢复期的同身份重新授权，再逐条核验凭据日志与归档回执。各阶段分别确认，原文件和旧尝试保留，后台仍受恢复保护。</p>
    <a className="text-brand underline" href="#/storage/sources">查看账号并重新授权</a>
    <Button disabled={busy || query.loading} onClick={() => { setEvidence(undefined); setPage(0); onChanged(); void act(query.reload, "凭据恢复记录已刷新"); }}>刷新凭据恢复记录</Button>
    {query.error && <p role="alert">{query.error}</p>}
    {query.data && !valid && <p role="alert">凭据恢复列表或代次不匹配，请刷新整体恢复状态</p>}
    {records.slice(page * 20, page * 20 + 20).map((record) => <div key={`${record.account_id}:${record.preparation_id ?? "active"}`} className="space-y-1 border-t border-line pt-2">
      <p className="wrap-anywhere">账号：{record.account_id}；{record.completion_id ? "已完成归档回执" : record.preparation_id ? "未完成归档准备" : "活动凭据日志"}</p>
      {record.preparation_id && <p className="wrap-anywhere">准备：{record.preparation_id}；来源：{record.source_count}；已登记尝试：{record.attempt_count}</p>}
      {record.completion_id && <p className="wrap-anywhere">完成回执：{record.completion_id}</p>}
      <Button disabled={busy || query.loading || !!query.error} aria-label={`${record.completion_id ? "核验终态结算" : record.preparation_id ? "核验归档复制" : "核验凭据日志"} ${record.preparation_id ?? record.account_id}`} onClick={() => void act(() => review(record), "凭据日志只读核验已完成")}>{record.completion_id ? "核验终态结算" : record.preparation_id ? "核验归档复制" : "核验凭据日志"}</Button>
    </div>)}
    {valid && records.length === 0 && <p>没有凭据恢复记录，请重新核验整体恢复状态。</p>}
    <div className="flex gap-2">
      <Button disabled={busy || query.loading || page === 0} onClick={() => { setEvidence(undefined); setPage(page - 1); }}>上一页凭据记录</Button>
      <Button disabled={busy || query.loading || (page + 1) * 20 >= records.length} onClick={() => { setEvidence(undefined); setPage(page + 1); }}>下一页凭据记录</Button>
    </div>
    {evidence && <div role="status" className="space-y-2 border-t border-line pt-2">
      <p className="wrap-anywhere">当前身份：{evidence.result.review.authorization_evidence.user_id}；本次授权版本：{evidence.result.review.authorization_evidence.token_version}</p>
      {evidence.phase === "prepare" ? <>
        {evidence.result.review.observation.sources.map((s) => <p key={s.name} className="wrap-anywhere">日志：{s.name}；原输入版本：{s.expected_version}；加密大小：{s.object.size} 字节</p>)}
        <p>只读核验已完成。原日志仍保留并阻断开放，请保持恢复保护。</p>
        <Button disabled={busy || query.loading || !valid || !!query.error} onClick={() => void submit("prepare")}>{labels.prepare}</Button>
      </> : <>
        {evidence.result.review.layout.attempts.map((a) => <p key={a.attempt_id} className="wrap-anywhere">尝试：{a.attempt_id}；副本大小：{a.copies.map((c) => c.object ? `${c.object.size} 字节` : "不存在").join("、")}</p>)}
        {evidence.phase === "settle" ? <Button disabled={busy || query.loading || !valid || !!query.error} onClick={() => void submit("settle")}>{labels.settle}</Button>
          : evidence.result.actions?.map((phase) => <Button key={phase} disabled={busy || query.loading || !valid || !!query.error} onClick={() => void submit(phase)}>{labels[phase]}</Button>)}
        {evidence.phase === "copy" && evidence.result.actions?.length === 0 && <p>当前准备已达到尝试预算，请保留文件并继续恢复保护。</p>}
      </>}
    </div>}
  </div>;
}
