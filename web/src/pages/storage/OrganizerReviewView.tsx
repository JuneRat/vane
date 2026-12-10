import { useState } from "react";
import type { Call } from "../../api";
import { Button } from "../../components/ui/Button";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import type { OrganizerExecution, OrganizerReview, OrganizerReviewMode } from "./organizer";
import { Select } from "../../components/ui/FormControls";

type Preview = { review: OrganizerReview; review_hash: string };
type Props = { execution: OrganizerExecution; call: Call; busy: boolean; reload: () => Promise<unknown>; work: (key: string, fn: (signal: AbortSignal) => Promise<void>) => Promise<void> };

export function ReviewEvidence({ review }: { review: OrganizerReview }) {
  return <div className="space-y-1 text-xs text-secondary">
    <p>第 {review.step + 1} 步：{review.position === "before" ? "当前布局与动作前一致" : review.position === "after" ? "当前布局与动作后效果一致" : review.position === "current_directory" ? "目录身份与原父目录一致，接受当前名称" : review.position === "current_directory_location" ? "空目录身份与其余对象一致，接受受检范围内的当前位置" : review.position === "current_directory_contents" ? "目录位置与原命令一致，接受原计划文件的有限非空内容" : "原文件身份和内容一致，接受当前位置"}</p>
    {review.directory && <p>目录 ID：{review.directory.id} · {review.directory.source === "receipt" ? "原始回执" : "管理员指定"}</p>}
    {review.location && <p className="wrap-anywhere">当前父目录 ID：{review.location.parent_id} · {review.directory ? "目录名" : "文件名"}：{review.location.name}</p>}
    {review.files && <><p>已核验目录内 {review.files.length} 个原计划文件：</p><ul aria-label="核验的目录文件" className="space-y-1">{review.files.map(file => <li key={file.id} className="wrap-anywhere">{file.name} · ID：{file.id} · {file.size_bytes} 字节{file.mtime && <> · 修改时间：{file.mtime}</>}</li>)}</ul></>}
    <p>观察时间：{review.observed_started_at} 至 {review.observed_finished_at}</p>
    <p>这是本次观察结果，原请求的未知记录保留。动作前布局不能证明请求未发送；动作后布局也不能证明变化来自原请求。</p>
  </div>;
}

export function OrganizerReviewView({ execution: e, call, busy, reload, work }: Props) {
  const [directory, setDirectory] = useState("");
  const [mode, setMode] = useState<OrganizerReviewMode>("planned_layout");
  const [preview, setPreview] = useState<{ value: Preview; directory: string; mode: OrganizerReviewMode; revision: string; hash: string } | null>(null);
  const index = e.steps.findIndex((step) => step.status === "IN_FLIGHT");
  const needsIdentity = e.commands[index]?.kind === "CREATE_DIRECTORY" && !e.steps[index]?.created_id;
  const canReviewLocation = ["MOVE_FILE", "RENAME_FILE"].includes(e.commands[index]?.kind);
  const canReviewDirectory = e.commands[index]?.kind === "CREATE_DIRECTORY";
  const directoryMode = mode === "current_directory" || mode === "current_directory_location" || mode === "current_directory_contents";
  const reviewMode = (canReviewLocation && mode === "current_location") || (canReviewDirectory && directoryMode) ? mode : "planned_layout";
  const directoryId = needsIdentity ? directory.trim() : "";
  const valid = (!directoryId || /^[1-9][0-9]{0,18}$/.test(directoryId)) && !(canReviewDirectory && directoryMode && needsIdentity && !directoryId);
  const revision = Number(e.revision);
  const active = preview && preview.revision === e.revision && preview.hash === e.journal_hash && preview.directory === directoryId && preview.mode === reviewMode ? preview.value : null;
  const body = { expected_revision: revision, expected_journal_hash: e.journal_hash, ...(directoryId ? { directory_id: directoryId } : {}), ...(reviewMode !== "planned_layout" ? {mode: reviewMode} : {}) };
  const path = `/api/v1/organizer/executions/${e.execution_id}`;
  return <div className="space-y-3 rounded-lg border border-line p-3" aria-label="未知写入核验">
    <p className="text-xs text-muted">只读核对当前目录和文件，核验后可永久终止剩余计划。不会继续整理或重发未知写入。</p>
    {(canReviewLocation || canReviewDirectory) && <label className="block space-y-1 text-xs text-secondary">核验范围<Select aria-label="未知写入核验范围" value={reviewMode} disabled={busy} onChange={(event) => { setMode(event.target.value as OrganizerReviewMode); setPreview(null); }}><option value="planned_layout">原动作前后布局</option>{canReviewLocation && <option value="current_location">原文件的当前位置</option>}{canReviewDirectory && <><option value="current_directory">原创建目录的当前名称</option><option value="current_directory_location">原创建目录的受检当前位置</option><option value="current_directory_contents">原创建目录的有限非空内容</option></>}</Select></label>}
    {reviewMode === "current_location" && <p className="text-xs text-muted">仅接受原收件箱、归档根、已扫描收件箱目录和已验证创建目录内的原文件；其余对象须保持原布局。</p>}
    {reviewMode === "current_directory" && <p className="text-xs text-muted">仅接受原父目录内的空目录及其当前名称，目录身份和其余对象须保持；无回执时须填写核验的目录 ID。</p>}
    {reviewMode === "current_directory_location" && <p className="text-xs text-muted">仅接受原收件箱、归档根、已扫描收件箱目录和已验证创建目录内的明确空目录；其余对象须保持，不读取既有归档子树。</p>}
    {reviewMode === "current_directory_contents" && <p className="text-xs text-muted">目录须保持原父目录和名称，只接受原计划明确移入该目录的文件；文件身份、名称、大小和 SHA1 须匹配，其余对象保持。新文件、子目录或其他内容变化须继续处理。</p>}
    {needsIdentity && <label className="block space-y-1 text-xs text-secondary">核对的目录 ID（无回执时）<input aria-label="核对的目录 ID" className="block w-full rounded border border-line bg-surface px-3 py-2" value={directory} onChange={(event) => setDirectory(event.target.value)} placeholder="首次核验可留空；已出现目录时需填写确认过的 ID" /></label>}
    {!valid && <p role="alert" className="text-xs text-danger">{directoryMode && !directoryId ? "目录核验需要明确的目录 ID。" : "目录 ID 须为不以 0 开头的 1–19 位数字。"}</p>}
    <Button size="sm" variant="secondary" disabled={busy || !valid || !e.journal_hash || !Number.isSafeInteger(revision)} onClick={() => void work(e.execution_id, async (signal) => {
      setPreview(null);
      const value = await call<Preview>(`${path}/review`, "POST", body, signal);
      setPreview({value, directory: directoryId, mode: reviewMode, revision: e.revision, hash: e.journal_hash!});
    })}>只读核验未知写入</Button>
    {active && <><ReviewEvidence review={active.review} /><Button size="sm" variant="danger" disabled={busy} onClick={async () => {
      if (!await confirmAction("接受本次观察结果并永久终止剩余计划？将重新核验当前布局后解除占用，原未知日志保留，此执行不能恢复。")) return;
      await work(e.execution_id, async (signal) => {
        setPreview(null);
        await call(`${path}/disposition`, "POST", {...body, kind: "abandon_reviewed", expected_review_hash: active.review_hash}, signal);
        await reload();
      });
    }}>确认核验并终止剩余计划</Button></>}
  </div>;
}
