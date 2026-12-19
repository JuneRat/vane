import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../ui/Card";
import { Button } from "../ui/Button";
import { confirmAction } from "../ui/ConfirmDialog";

export function RecoveryAdmission() {
  const { call, refresh } = useConsole();
  const { act, busy } = useAsyncAction(refresh);
  return (
    <Card title="维护 / 恢复暂停保护">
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
          恢复后台调度时，系统会自动将本地同步目录重新绑定到当前挂载的设备与 inode，并清空历史失踪宽限计数，避免旧备份引发误删。
        </p>
        <Button
          disabled={busy}
          onClick={async () => {
            if (
              !(await confirmAction(
                "确认已检查当前账号、同步目录与待审删除，并恢复后台调度？",
                { ackLabel: "我已核对当前挂载与配置，确认恢复后台调度。" },
              ))
            ) {
              return;
            }
            void act(async () => {
              await call("/api/v1/recovery/admit", "POST", {
                acknowledge_current_state: true,
              });
            }, "后台调度已恢复");
          }}
        >
          确认恢复后台调度
        </Button>
      </div>
    </Card>
  );
}
