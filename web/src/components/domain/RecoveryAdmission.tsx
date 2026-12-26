import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import type { RecoveryHoldMode } from "../../api/types";
import { Card } from "../ui/Card";
import { Button } from "../ui/Button";
import { confirmAction } from "../ui/ConfirmDialog";

export function RecoveryAdmission({ mode }: { mode?: RecoveryHoldMode }) {
  const { call, refresh } = useConsole();
  const { act, busy } = useAsyncAction(refresh);
  const maintenance = mode === "maintenance";

  if (maintenance) {
    return (
      <Card title="日常维护暂停中">
        <div className="space-y-3 text-xs text-secondary">
          <p>
            后台同步、事件轮询、预热与删除调度已临时暂停。继续运行仅恢复后台调度，不会重新绑定本地目录身份，也不会清空缺失宽限计数或重置子树核验。
          </p>
          <p>
            如维护期间更换过硬盘或挂载目录，请前往{" "}
            <a className="text-brand underline" href="#/settings/reference">
              设置 → 系统与维护 → 运维与备份参考
            </a>{" "}
            执行备份恢复确认。
          </p>
          <Button
            disabled={busy}
            onClick={async () => {
              if (
                !(await confirmAction(
                  "确认继续后台调度？仅恢复后台同步、事件轮询、预热与删除调度，不会重新绑定目录身份或清理历史核验状态。",
                ))
              ) {
                return;
              }
              void act(
                () => call("/api/v1/recovery/resume", "POST"),
                "后台调度已继续运行",
              );
            }}
          >
            继续后台调度
          </Button>
        </div>
      </Card>
    );
  }

  return (
    <Card title="备份恢复暂停保护">
      <div className="space-y-3 text-xs text-secondary">
        <p>
          后台同步、事件轮询、预热与删除执行已暂停。请先检查当前
          {" "}<a className="text-brand underline" href="#/storage/sources">网盘账号授权</a>、
          {" "}<a className="text-brand underline" href="#/tasks">同步目录配置</a>、
          {" "}<a className="text-brand underline" href="#/activity/runs">近期运行</a>
          {" "}与{" "}
          <a className="text-brand underline" href="#/activity/approvals">待审删除</a>。
        </p>
        <p>
          执行备份恢复确认时，系统会核对并重新绑定本地同步目录的设备与 inode，清空历史缺失宽限计数并重置未归档子树核验，避免旧备份引发误删。
        </p>
        <Button
          disabled={busy}
          onClick={async () => {
            if (
              !(await confirmAction(
                "确认已检查当前账号、本地挂载目录与待审删除，并执行备份恢复确认？此操作会重新绑定本地目录设备与 inode、清空历史缺失宽限计数并重置未归档子树核验。",
                { ackLabel: "我已核对当前挂载与配置，确认重新绑定并恢复后台调度。" },
              ))
            ) {
              return;
            }
            void act(async () => {
              await call("/api/v1/recovery/admit", "POST", {
                acknowledge_current_state: true,
              });
            }, "已完成备份恢复确认并恢复后台调度");
          }}
        >
          确认恢复后台调度
        </Button>
      </div>
    </Card>
  );
}
