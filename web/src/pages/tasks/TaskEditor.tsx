import { Input, FieldGrid, Field } from "../../components/ui/FormControls";
import type { Task, Account } from "../../api";
import { DirectoryPicker } from "../../components/domain/DirectoryBrowser";
import { Schedule } from "../../components/domain/SchedulePicker";
import {
  TaskSettings,
  defaultTaskSettings,
  taskSettingsDraft,
  taskSettingsValues,
  type TaskSettingsDraft,
} from "./TaskSettings";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { navigate, parseRoute } from "../../lib/router";
import { base, type Action, type Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
type Props = { call: Call; act: Action; onCreated?: (task: Task) => void };
type TaskDraft = Pick<
  Task,
  | "name"
  | "account_id"
  | "remote_root_id"
  | "remote_root_path"
  | "local_root"
  | "enabled"
  | "incremental_cron_expr"
> &
  TaskSettingsDraft;
function taskDraft(task: Task | undefined, accounts: Account[]): TaskDraft {
  return {
    name: task?.name ?? "",
    account_id: task?.account_id ?? accounts.find((a) => a.id === parseRoute().query.get("account_id"))?.id ?? accounts[0]?.id ?? "",
    remote_root_id: task?.remote_root_id ?? "0",
    remote_root_path: task?.remote_root_path ?? "/",
    local_root: task?.local_root ?? "",
    enabled: task?.enabled ?? true,
    incremental_cron_expr: task?.incremental_cron_expr ?? null,
    ...taskSettingsDraft(task ?? defaultTaskSettings),
  };
}
export function TaskEditor({
  task,
  accounts,
  call,
  act: after,
  onCreated,
}: { task?: Task; accounts: Account[] } & Props) {
  const draft = useDraftForm(taskDraft(task, accounts)),
    v = draft.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const canMove = !task || task.has_records === false;
  return (
    <>
      <Card title={task ? "任务设置" : "新建任务"}>
        <form
          className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
          onSubmit={(e) => {
            e.preventDefault();
            void act(async () => {
              const {
                account_id,
                remote_root_id,
                remote_root_path,
                local_root,
                ...settings
              } = v;
              const saved = await call<Task>(
                base + "/sync-tasks" + (task ? "/" + task.id : ""),
                task ? "PATCH" : "POST",
                {
                  ...settings,
                  ...taskSettingsValues(v),
                  name: v.name.trim(),
                  cron_expr: null,
                  incremental_cron_expr: v.incremental_cron_expr || null,
                  ...(canMove
                    ? {
                        account_id,
                        remote_root_id,
                        remote_root_path,
                        local_root,
                      }
                    : {}),
                },
              );
              draft.reset(taskDraft(saved, accounts));
              if (!task) onCreated?.(saved);
            }, "任务已保存");
          }}
        >
          <FieldGrid>
            <Field>
              任务名称
              <Input
                required
                value={v.name}
                onChange={(e) => draft.set({ ...v, name: e.target.value })}
              />
            </Field>
            {canMove && (
              <>
                <DirectoryPicker
                  accounts={accounts}
                  value={v}
                  call={call}
                  onChange={(fields) => draft.set({ ...v, ...fields })}
                />
                <Field>
                  本地媒体目录
                  <Input
                    required
                    value={v.local_root}
                    onChange={(e) =>
                      draft.set({ ...v, local_root: e.target.value })
                    }
                    placeholder="/media/Movies"
                  />
                </Field>
              </>
            )}
            <Schedule
              name="inc"
              label="增量"
              value={v.incremental_cron_expr || ""}
              onChange={(incremental_cron_expr) =>
                draft.set({ ...v, incremental_cron_expr })
              }
            />
          </FieldGrid>
          <Field inline>
            <Input
              type="checkbox"
              checked={v.enabled}
              onChange={(e) => draft.set({ ...v, enabled: e.target.checked })}
            />
            启用
          </Field>
          {task?.has_records && (
            <p className="my-2.5 wrap-anywhere text-muted">
              所属账号：{accounts.find((a) => a.id === task.account_id)?.name || task.account_id}
              <br />
              远端根目录{" "}
              <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                {task.remote_root_path}
              </code>{" "}
              · ID{" "}
              <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                {task.remote_root_id}
              </code>
              <br />
              本地根目录{" "}
              <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                {task.local_root}
              </code>
              <small className="block font-normal wrap-anywhere text-xs text-muted">
                已有运行或文件记录，账号与根目录已锁定。调整归属需要另建任务。
              </small>
            </p>
          )}
          <TaskSettings
            value={v}
            onChange={(settings) => draft.set({ ...v, ...settings })}
          />
          <Button loading={busy} disabled={!task && !accounts.length}>
            保存任务
          </Button>
          {draft.dirty && (
            <small className="block font-normal wrap-anywhere text-xs text-muted">
              有未保存的修改
            </small>
          )}
        </form>
      </Card>
      {task && (
        <Card title="删除任务">
          <p className="my-2.5 wrap-anywhere text-muted">
            清除管理记录、运行历史、绑定、预热与待审批记录。本地文件及网盘源文件保留。
          </p>
          <Button
            variant="danger"
            disabled={busy}
            onClick={async () => {
              if (
                await confirmAction(
                  "删除任务会清除管理记录，并使相关播放链接失效。",
                  { name: task.name },
                )
              )
                void act(async () => {
                  await call(base + "/sync-tasks/" + task.id, "DELETE");
                  draft.reset(v);
                  navigate("tasks");
                }, "任务已删除，本地文件已保留");
            }}
          >
            删除任务
          </Button>
        </Card>
      )}
    </>
  );
}
