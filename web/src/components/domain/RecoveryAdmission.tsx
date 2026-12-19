import { useState } from "react";
import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../ui/Card";
import { Button } from "../ui/Button";
import { confirmAction } from "../ui/ConfirmDialog";
import { LocalIntentRecovery } from "./LocalIntentRecovery";
import { CredentialRecovery } from "./CredentialRecovery";

type Review = {
  epoch: string;
  ready: boolean;
  evidence_hash: string | null;
  blockers: Record<string, number>;
  root_changes?: { local_root: string; previous: [string, string] | null; observed: { task: string; device: string; inode: string } }[];
  issues: { kind: string; id: string; code: string }[];
};
const labels: Record<string, string> = {
  sync_runs: "未结束的同步运行", library_requests: "未结束的入库请求",
  organizer_executions: "待处置的整理执行", local_intents: "未决本地写入",
  pending_deletes: "旧删除审批", prewarm_runs: "待重置的预热进度",
  prewarm_targets: "待重置的自动预热", credential_journal: "待核对的凭据恢复记录",
  credential_preparations: "未完成的凭据归档准备",
};
const destinations: Record<string, [string, string]> = {
  sync_runs: ["activity/runs", "查看并取消旧运行"], library_requests: ["tasks", "选择任务并取消旧请求"],
  organizer_executions: ["storage/organizer", "核验整理并显式处置"], pending_deletes: ["activity/approvals", "查看并拒绝旧删除审批"],
  prewarm_runs: ["tasks", "选择任务并重置预热"], prewarm_targets: ["tasks", "选择任务并重置自动预热"],
};
const guidance: Record<string, string> = {
  local_intents: "在下方逐条核对本地文件和写入意向，确认处置结果后重新核验。",
  credential_journal: "在下方核对原账号的凭据日志与结算回执。重新授权后仍需处理未决记录。",
  credential_preparations: "在下方凭据恢复记录中找到已准备的归档，核对尝试和完成回执。",
};

function BindingIssue({item}: {item: Review["issues"][number]}) {
  const id = encodeURIComponent(item.id);
  const action = item.kind === "account"
    ? [`storage/sources/${id}?tab=auth`, "检查原账号身份和授权"]
    : item.kind === "task" ? [`tasks/${id}/media`, "检查同步目录和媒体绑定"]
    : item.kind === "organizer_rule" ? ["storage/organizer", "检查收件箱和归档目录"] : null;
  return <p className="wrap-anywhere">
    {item.kind === "account" ? "账号身份或凭据" : "目录或媒体绑定"}未通过：{item.id}
    {action && <> · <a href={`#/${action[0]}`}>{action[1]}</a></>}
  </p>;
}

export function RecoveryAdmission() {
  const { call, refresh, overview } = useConsole();
  const [review, setReview] = useState<Review>();
  const { act, busy } = useAsyncAction(refresh);
  const blockers = Object.entries(review?.blockers ?? {}).filter(([, n]) => n > 0);
  const changes = review?.root_changes ?? [];
  const canAdmit = review?.ready && review.epoch === overview?.recovery?.epoch &&
    !!review.evidence_hash && !blockers.length && !review.issues.length;
  return <Card title="旧备份恢复保护">
    <div className="space-y-3 text-xs text-secondary">
      <p>后台写入已暂停。先取消旧同步和入库请求、处置未完成整理、拒绝旧删除审批，并重置未完成的预热。未决本地写入需单独核对。</p>
      <p>核验将读取当前账号身份、网盘目录和媒体绑定。当前观察无法证明旧网盘请求已结束，开放后仍需留意延迟生效的变更。</p>
      <Button disabled={busy} onClick={() => void act(async () => {
        setReview(undefined);
        setReview(await call<Review>("/api/v1/recovery/review", "POST"));
      }, "恢复核验已完成")}>核验恢复状态</Button>
      {review && <div role="status" className="space-y-2">
        {blockers.map(([key, n]) => <div key={key}><p>{labels[key] ?? key}：{n}</p>{guidance[key] && <p>{guidance[key]}</p>}{destinations[key] && <a className="text-brand underline" href={`#/${destinations[key][0]}`}>{destinations[key][1]}</a>}</div>)}
        {review.issues.map((item) => <BindingIssue key={`${item.kind}:${item.id}:${item.code}`} item={item} />)}
        {changes.length > 0 && <div className="space-y-1 wrap-anywhere">
          <p className="text-warn">开放写入将登记以下目录的设备号和 inode。请先核对挂载位置及原文件。</p>
          {changes.map(({local_root, previous, observed}) => <p key={observed.task}>
            <code>{local_root}</code> · {previous ? previous.join(" / ") : "未登记"} → {observed.device} / {observed.inode}
          </p>)}
        </div>}
        {!canAdmit && <p className="text-warn">后台写入保持暂停。处理上述异常后，请重新核验恢复状态。</p>}
        {canAdmit && <>
          <p>当前绑定已通过核验，未发现阻止开放的旧任务。</p>
          <Button disabled={busy} onClick={async () => {
            if (!await confirmAction("确认已检查当前绑定与未决操作，并开放后台写入？提交时会重新核验；观察结果不代表历史网盘请求的结算证明。", { ackLabel: changes.length ? "我已核对挂载和原文件，同意登记列出的目录身份并恢复后台写入。" : "我已核对绑定和未决操作，确认恢复后台写入。" })) return;
            void act(async () => {
              setReview(undefined);
              await call("/api/v1/recovery/admit", "POST", { epoch: review.epoch, evidence_hash: review.evidence_hash, acknowledge_current_state: true });
            }, "后台写入已开放");
          }}>确认开放后台写入</Button>
        </>}
      </div>}
      {overview?.recovery?.held && <LocalIntentRecovery key={`local:${overview.recovery.epoch}`} epoch={overview.recovery.epoch} onSettled={() => setReview(undefined)} />}
      {overview?.recovery?.held && <CredentialRecovery key={overview.recovery.epoch} epoch={overview.recovery.epoch} onChanged={() => setReview(undefined)} />}
    </div>
  </Card>;
}
