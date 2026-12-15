import { useState } from "react";
import type { ManagedFilePage } from "../../api";
import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Button } from "../ui/Button";
import { confirmAction } from "../ui/ConfirmDialog";

type Action = "retain_source" | "retain_target" | "abandon_intent";
type FileReview = {
  review: {
    epoch: string; file_id: string; source_path: string; target_path: string | null;
    source: { state: string }; target: { state: string } | null;
  };
  evidence_hash: string;
  actions: Action[];
};
const actions: Record<Action, string> = {
  retain_source: "保留原路径登记", retain_target: "保留目标路径登记", abandon_intent: "放弃未决登记并保留现存文件",
};
const states: Record<string, string> = {
  owned: "内容与受管指纹匹配", absent: "当前不存在", foreign: "现存内容不属于此登记", unverified: "现存内容缺少可核验的指纹",
};
export function LocalIntentRecovery({ epoch, onSettled }: { epoch: string; onSettled: () => void }) {
  const { call, refresh } = useConsole();
  const { act, busy } = useAsyncAction(refresh);
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const [review, setReview] = useState<FileReview>();
  const cursor = cursors[cursors.length - 1];
  const params = new URLSearchParams({ status: "WRITING,MOVING", limit: "20" });
  if (cursor) params.set("after", cursor);
  const query = usePollingQuery<ManagedFilePage>(call, `/api/v1/media-files?${params}`, 0);
  function page(next: (string | null)[]) { setReview(undefined); setCursors(next); }
  return <div className="space-y-3 rounded border border-line p-3">
    <h3 className="font-medium text-primary">未决本地文件意向</h3>
    <p>先取消文件所属任务的旧运行和入库请求，再逐条核验本地意向。处置会保留文件内容，完成后仍需重新核验整体恢复状态。</p>
    <Button disabled={busy || query.loading} onClick={() => {
      setReview(undefined); void act(query.reload, "未决文件已刷新");
    }}>刷新未决文件</Button>
    {query.error && <p role="alert">{query.error}</p>}
    {query.data?.items.map((file) => <div key={file.id} className="space-y-1 border-t border-line pt-2">
      <p className="wrap-anywhere">{file.remote_rel_path}（{file.status === "WRITING" ? "未决写入" : "未决移动"}）</p>
      <a className="text-brand underline" href={`#/tasks/${file.task_id}`}>查看所属任务</a>
      <Button disabled={busy} aria-label={`核验本地意向 ${file.remote_rel_path}`} onClick={() => void act(async () => {
        setReview(undefined);
        const result = await call<FileReview>(`/api/v1/recovery/files/${file.id}/review`, "POST");
        if (result.review.file_id !== file.id || result.review.epoch !== epoch
          || !/^[0-9a-f]{64}$/.test(result.evidence_hash)
          || !Array.isArray(result.actions) || result.actions.some((a) => !Object.hasOwn(actions, a))) {
          throw new Error("本地意向核验结果不匹配，请刷新后重新核验");
        }
        setReview(result);
      }, "本地意向核验已完成")}>核验本地意向</Button>
    </div>)}
    {query.data?.items.length === 0 && <p>此页没有未决本地意向，请重新核验整体恢复状态。</p>}
    <div className="flex gap-2">
      <Button disabled={busy || query.loading || cursors.length === 1} onClick={() => page(cursors.slice(0, -1))}>上一页未决文件</Button>
      <Button disabled={busy || query.loading || !query.data?.next} onClick={() => page([...cursors, query.data?.next ?? null])}>下一页未决文件</Button>
    </div>
    {review && <div role="status" className="space-y-2 border-t border-line pt-2">
      <p className="wrap-anywhere">登记路径：{review.review.source_path}；{states[review.review.source.state] ?? "无法核验"}</p>
      {review.review.target_path && <p className="wrap-anywhere">待移动目标：{review.review.target_path}；{states[review.review.target?.state ?? ""] ?? "无法核验"}</p>}
      {review.actions.map((action) => <Button key={action} disabled={busy} onClick={async () => {
        if (!await confirmAction(`接受当前本地核验并${actions[action]}？现存文件将保留，提交时会重新核验。后台写入仍需单独确认开放。`, { ackLabel: action === "abandon_intent" ? "我确认放弃本次登记，保留现存文件。" : undefined })) return;
        void act(async () => {
          const current = review;
          setReview(undefined);
          await call(`/api/v1/recovery/files/${current.review.file_id}/disposition`, "POST", {
            epoch: current.review.epoch, evidence_hash: current.evidence_hash, action, acknowledge_current_state: true,
          });
          onSettled();
          await query.reload();
        }, "本地意向已处置，请重新核验整体恢复状态");
      }}>{actions[action]}</Button>)}
    </div>}
  </div>;
}
