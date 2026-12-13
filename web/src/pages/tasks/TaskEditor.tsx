import { useState } from "react";
import {
  Input,
  Select,
  FieldGrid,
  Field,
  Switch,
} from "../../components/ui/FormControls";
import type { Task, Account, Server, Binding, Library } from "../../api";
import { DirectoryPicker } from "../../components/domain/DirectoryBrowser";
import { Schedule } from "../../components/domain/SchedulePicker";
import {
  TaskSettings,
  SyncFilterFields,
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
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { StickySaveBar } from "../../components/ui/StickySaveBar";
import { ArrowLeft, ArrowRight, Check, Lock, RefreshCw } from "lucide-react";

type Props = {
  call: Call;
  act: Action;
  onCreated?: (task: Task) => void;
};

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
    account_id:
      task?.account_id ??
      accounts.find((a) => a.id === parseRoute().query.get("account_id"))?.id ??
      accounts[0]?.id ??
      "",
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
  servers = [],
  call,
  act: after,
  onCreated,
}: { task?: Task; accounts: Account[]; servers?: Server[] } & Props) {
  if (!task) {
    return (
      <TaskCreateWizard
        accounts={accounts}
        servers={servers}
        call={call}
        act={after}
        onCreated={onCreated}
      />
    );
  }
  return (
    <TaskEditForm task={task} accounts={accounts} call={call} act={after} />
  );
}

function TaskCreateWizard({
  accounts,
  servers,
  call,
  act: after,
  onCreated,
}: {
  accounts: Account[];
  servers: Server[];
  call: Call;
  act: Action;
  onCreated?: (task: Task) => void;
}) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const draft = useDraftForm(taskDraft(undefined, accounts));
  const v = draft.value;
  const [customBindings, setCustomBindings] = useState<Binding[] | null>(null);
  const bindings: Binding[] =
    customBindings ??
    (servers.length === 1
      ? [{ media_server_id: servers[0].id, library_id: null }]
      : []);
  const setBindings = (next: Binding[]) => setCustomBindings(next);
  const [catalog, setCatalog] = useState<Record<string, Library[]>>({});
  const [prewarmAutoNew, setPrewarmAutoNew] = useState(true);
  const [prewarmScheduled, setPrewarmScheduled] = useState(false);
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));

  const step1Valid =
    v.name.trim().length > 0 &&
    v.account_id.length > 0 &&
    v.remote_root_id.trim().length > 0 &&
    v.remote_root_path.trim().length > 0 &&
    v.local_root.trim().length > 0;

  const steps = [
    { num: 1 as const, label: "账号与目录" },
    { num: 2 as const, label: "媒体库" },
    { num: 3 as const, label: "过滤（可选）" },
  ];

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!step1Valid) {
      setStep(1);
      return;
    }
    void act(async () => {
      const {
        account_id,
        remote_root_id,
        remote_root_path,
        local_root,
        ...settings
      } = v;
      const saved = await call<Task>(`${base}/sync-tasks`, "POST", {
        ...settings,
        ...taskSettingsValues(v),
        name: v.name.trim(),
        cron_expr: null,
        incremental_cron_expr: v.incremental_cron_expr || null,
        account_id,
        remote_root_id,
        remote_root_path,
        local_root: local_root.trim(),
      });
      const warnings: string[] = [];
      if (bindings.length > 0) {
        try {
          await call(`${base}/sync-tasks/${saved.id}/servers`, "PUT", bindings);
        } catch {
          warnings.push("媒体库绑定未保存，请在任务页补充");
        }
      }
      if (prewarmAutoNew || prewarmScheduled) {
        try {
          await call(`${base}/sync-tasks/${saved.id}/prewarm`, "PUT", {
            enabled: prewarmScheduled,
            auto_new: prewarmAutoNew,
            cron_expr: "0 18 * * *",
            interval_secs: 30,
            max_items: 50,
          });
        } catch {
          warnings.push("预热设置未保存，请在任务页补充");
        }
      }
      draft.reset(taskDraft(saved, accounts));
      onCreated?.(saved);
      if (warnings.length) return `任务已创建，但${warnings.join("；")}`;
    }, "同步任务已创建，现在可选择目录执行首次扫描");
  }

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <Button
            variant="ghost"
            size="icon"
            type="button"
            aria-label="返回任务列表"
            onClick={() => navigate("tasks")}
          >
            <ArrowLeft size={16} />
          </Button>
          <div>
            <h2 className="text-lg font-semibold tracking-tight text-ink">
              新建同步任务
            </h2>
            <p className="text-xs text-muted">
              选择目录并绑定媒体库。首次入库需要手动扫描。
            </p>
          </div>
        </div>

        <ol className="flex items-center gap-1.5" aria-label="创建步骤">
          {steps.map((s) => (
            <li key={s.num}>
              <button
                type="button"
                onClick={() => (s.num === 1 || step1Valid) && setStep(s.num)}
                className={`inline-flex cursor-pointer items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-medium transition-colors ${
                  step === s.num
                    ? "border-ink bg-primary-bg text-primary-fg"
                    : step > s.num
                      ? "border-good-line bg-good-soft text-good"
                      : "border-line bg-surface text-muted"
                }`}
              >
                <span className="font-mono text-[11px]">
                  {step > s.num ? "✓" : s.num}
                </span>
                <span>{s.label}</span>
              </button>
            </li>
          ))}
        </ol>
      </div>

      <form onSubmit={(e) => void submit(e)}>
        <Card>
          {step === 1 && (
            <div className="space-y-4">
              <FieldGrid>
                <Field>
                  <span>任务名称</span>
                  <Input
                    required
                    autoFocus
                    maxLength={128}
                    placeholder="例如：电影库 / 剧集库"
                    value={v.name}
                    onChange={(e) => draft.set({ ...v, name: e.target.value })}
                  />
                </Field>
                <Field>
                  <span>本地输出目录（容器内路径）</span>
                  <Input
                    required
                    className="font-mono"
                    placeholder="例如：/media/Movies"
                    value={v.local_root}
                    onChange={(e) =>
                      draft.set({ ...v, local_root: e.target.value })
                    }
                  />
                </Field>
                <DirectoryPicker
                  accounts={accounts}
                  value={v}
                  call={call}
                  onChange={(fields) => draft.set({ ...v, ...fields })}
                />
              </FieldGrid>

              <div className="grid grid-cols-1 gap-4 border-t border-line pt-4 md:grid-cols-2">
                <Schedule
                  name="inc_cron"
                  label="定时增量同步（可选）"
                  value={v.incremental_cron_expr || ""}
                  onChange={(incremental_cron_expr) =>
                    draft.set({ ...v, incremental_cron_expr })
                  }
                />
                <div className="rounded-xl border border-line bg-subtle/25 p-3.5">
                  <Switch
                    checked={v.enabled}
                    onChange={(enabled) => draft.set({ ...v, enabled })}
                    label="创建后立即启用任务"
                    description="启用事件同步与增量计划；首次入库仍需手动选择目录"
                  />
                </div>
              </div>
            </div>
          )}

          {step === 2 && (
            <div className="space-y-5">
              <div className="space-y-3">
                <h3 className="text-sm font-semibold text-ink">
                  绑定媒体服务器（可选，推荐配置）
                </h3>
                {!servers.length ? (
                  <p className="rounded-lg border border-line bg-subtle/40 px-3.5 py-3 text-xs text-muted">
                    当前还没有媒体服务器，你可以先创建任务，之后在「媒体与播放」添加 Emby/Jellyfin 再绑定。
                  </p>
                ) : (
                  <div className="space-y-2.5">
                    {servers.map((s) => {
                      const b = bindings.find((x) => x.media_server_id === s.id);
                      return (
                        <div
                          key={s.id}
                          className={`space-y-2.5 rounded-xl border p-3.5 ${
                            b
                              ? "border-accent-line bg-accent-soft/25"
                              : "border-line bg-subtle/20"
                          }`}
                        >
                          <Switch
                            checked={!!b}
                            onChange={() =>
                              setBindings(
                                b
                                  ? bindings.filter((x) => x !== b)
                                  : [
                                      ...bindings,
                                      { media_server_id: s.id, library_id: null },
                                    ],
                              )
                            }
                            label={
                              <span className="inline-flex items-center gap-2">
                                <span>{s.name}</span>
                                <Badge tone="neutral">{s.server_kind}</Badge>
                              </span>
                            }
                            description={
                              <span className="font-mono text-[11px]">
                                {s.upstream_url}
                              </span>
                            }
                          />
                          {b && (
                            <div className="flex flex-wrap items-center gap-2 border-t border-line/70 pt-2.5 sm:flex-nowrap">
                              <Select
                                className="flex-1"
                                aria-label={"绑定媒体库 " + s.name}
                                value={b.library_id || ""}
                                onChange={(e) =>
                                  setBindings(
                                    bindings.map((x) =>
                                      x === b
                                        ? {
                                            ...x,
                                            library_id: e.target.value || null,
                                          }
                                        : x,
                                    ),
                                  )
                                }
                              >
                                <option value="">整个服务器（全库刷新）</option>
                                {catalog[s.id]?.map((l) => (
                                  <option key={l.id} value={l.id}>
                                    {l.name}
                                  </option>
                                ))}
                              </Select>
                              <WizardReadLibraries
                                call={call}
                                serverId={s.id}
                                onRead={(list) =>
                                  setCatalog((old) => ({ ...old, [s.id]: list }))
                                }
                              />
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>

              <details className="space-y-3 border-t border-line pt-4">
                <summary className="cursor-pointer text-sm font-medium text-ink">
                  播放预热 · 新片{prewarmAutoNew ? "自动预热" : "关闭"}，每日巡检{prewarmScheduled ? "开启" : "关闭"}
                </summary>
                <div className="space-y-3 rounded-xl border border-line bg-subtle/25 p-3.5">
                  <Switch
                    checked={prewarmAutoNew}
                    onChange={setPrewarmAutoNew}
                    label="开启新入库视频自动预热（推荐）"
                    description="新片通过事件/增量入库后自动通知媒体服务器探测音视频轨，提升首次起播速度"
                  />
                  <div className="border-t border-line/70 pt-3">
                    <Switch
                      checked={prewarmScheduled}
                      onChange={setPrewarmScheduled}
                      label="开启每日定时巡检预热（北京时间 02:00）"
                      description="低速补齐存量缺失 MediaInfo，播放繁忙时自动让步"
                    />
                  </div>
                </div>
              </details>
            </div>
          )}

          {step === 3 && (
            <div className="space-y-4">
              <SyncFilterFields
                value={v.sync_options}
                onChange={(sync_options) =>
                  draft.set({ ...v, sync_options })
                }
              />
            </div>
          )}

          <div className="mt-6 flex flex-wrap items-center justify-between gap-2 border-t border-line pt-4">
            <div>
              {step > 1 && (
                <Button
                  type="button"
                  variant="secondary"
                  onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
                >
                  <ArrowLeft size={14} />
                  上一步
                </Button>
              )}
            </div>
            <div className="flex items-center gap-2">
              {step < 3 ? (
                <>
                  <Button
                    type="button"
                    variant="secondary"
                    disabled={!step1Valid}
                    onClick={(event) => {
                      // React may reuse this node as the final submit button.
                      // Cancel this click's default action before changing steps.
                      event.preventDefault();
                      setStep((s) => (s === 1 ? 2 : 3));
                    }}
                  >
                    {step === 1 ? "下一步" : "自定义过滤"}
                    <ArrowRight size={14} />
                  </Button>
                  {step === 2 && (
                    <Button type="submit" loading={busy} disabled={!step1Valid}>
                      <Check size={14} />
                      使用默认过滤并创建
                    </Button>
                  )}
                </>
              ) : (
                <Button type="submit" loading={busy} disabled={!step1Valid}>
                  <Check size={14} />
                  创建同步任务
                </Button>
              )}
            </div>
          </div>
        </Card>
      </form>
    </div>
  );
}

function WizardReadLibraries({
  call,
  serverId,
  onRead,
}: {
  call: Call;
  serverId: string;
  onRead: (list: Library[]) => void;
}) {
  const { act, busy } = useAsyncAction(async () => {});
  return (
    <Button
      type="button"
      variant="secondary"
      size="sm"
      loading={busy}
      onClick={() =>
        void act(async () => {
          onRead(
            await call<Library[]>(
              `${base}/media-servers/${serverId}/libraries`,
            ),
          );
        }, "媒体库列表已读取")
      }
    >
      <RefreshCw size={12} />
      读取媒体库
    </Button>
  );
}

function TaskEditForm({
  task,
  accounts,
  call,
  act: after,
}: {
  task: Task;
  accounts: Account[];
  call: Call;
  act: Action;
}) {
  const initial = taskDraft(task, accounts);
  const draft = useDraftForm(initial);
  const v = draft.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const canMove = task.has_records === false;

  return (
    <div className="space-y-5">
      <form
        className="space-y-5"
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
            const saved = await call<Task>(`${base}/sync-tasks/${task.id}`, "PATCH", {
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
            });
            draft.reset(taskDraft(saved, accounts));
          }, "任务设置已保存");
        }}
      >
        <Card title="基础与调度设置">
          <div className="space-y-4">
            <FieldGrid>
              <Field>
                <span>任务名称</span>
                <Input
                  required
                  maxLength={128}
                  value={v.name}
                  onChange={(e) => draft.set({ ...v, name: e.target.value })}
                />
              </Field>
              <div className="rounded-xl border border-line bg-subtle/25 p-3">
                <Switch
                  checked={v.enabled}
                  onChange={(enabled) => draft.set({ ...v, enabled })}
                  label="启用此同步任务"
                  description="停用后暂停事件处理与定时增量；仍可手动触发"
                />
              </div>

              {canMove ? (
                <>
                  <DirectoryPicker
                    accounts={accounts}
                    value={v}
                    call={call}
                    onChange={(fields) => draft.set({ ...v, ...fields })}
                  />
                  <Field className="md:col-span-2">
                    <span>本地输出目录</span>
                    <Input
                      required
                      className="font-mono"
                      value={v.local_root}
                      onChange={(e) =>
                        draft.set({ ...v, local_root: e.target.value })
                      }
                    />
                  </Field>
                </>
              ) : (
                <div className="flex items-start gap-2.5 rounded-xl border border-line bg-subtle/40 px-3.5 py-3 text-xs text-muted md:col-span-2">
                  <Lock size={14} className="mt-0.5 shrink-0" />
                  <div className="min-w-0 space-y-1">
                    <p className="font-medium text-secondary">
                      已有运行或托管文件记录，所属账号与根目录已锁定
                    </p>
                    <p className="font-mono text-[11px] wrap-anywhere">
                      {accounts.find((a) => a.id === task.account_id)?.name ||
                        task.account_id}{" "}
                      · {task.remote_root_path} → {task.local_root}
                    </p>
                  </div>
                </div>
              )}
            </FieldGrid>

            <div className="border-t border-line pt-4">
              <div className="max-w-md">
                <Schedule
                  name="inc_cron"
                  label="定时增量同步"
                  value={v.incremental_cron_expr || ""}
                  onChange={(incremental_cron_expr) =>
                    draft.set({ ...v, incremental_cron_expr })
                  }
                />
              </div>
            </div>
          </div>
        </Card>

        <Card title="过滤规则、元数据与删除保护">
          <TaskSettings
            value={v}
            onChange={(next) => draft.set({ ...v, ...next })}
          />
          <div className="mt-4 flex justify-end border-t border-line pt-4">
            <Button loading={busy} disabled={!draft.dirty}>
              保存任务设置
            </Button>
          </div>
        </Card>

        <StickySaveBar
          dirty={draft.dirty}
          busy={busy}
          onReset={() => draft.reset(initial)}
          saveLabel="保存任务设置"
        />
      </form>

      <Card
        title="危险操作"
        description="永久退出调度并撤销入库凭据；保留根绑定、播放映射、文件登记和恢复历史。退役后不能重新启用。"
      >
        <Button
          variant="danger"
          disabled={busy}
          onClick={async () => {
            if (
              !(await confirmAction(
                `永久退役同步任务「${task.name}」？将停止新入库，保留文件与播放映射，不能重新启用。`,
                { name: task.name },
              ))
            )
              return;
            void act(async () => {
              await call(`${base}/sync-tasks/${task.id}`, "DELETE");
              draft.reset(draft.value);
              navigate("tasks");
            }, "同步任务已退役");
          }}
        >
          退役同步任务
        </Button>
      </Card>
    </div>
  );
}
