import { useRef, useState } from "react";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { suggestedNasHost, type Nas } from "../settings/NasSettings";
import { probeOutput } from "../../components/domain/OutputRow";
import { OutputPicker } from "./OutputPicker";
import { BindingFields } from "./MediaBindings";
import {
  Input,
  FieldGrid,
  Field,
  Switch,
} from "../../components/ui/FormControls";
import type { Task, Account, Server, Binding, DiagnosticCheck } from "../../api";
import { DirectoryPicker } from "../../components/domain/DirectoryBrowser";
import {
  TaskSettings,
  SyncFilterFields,
  MetadataPreset,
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
import { StickySaveBar } from "../../components/ui/StickySaveBar";
import { ArrowLeft, Check, Lock } from "lucide-react";

type Props = {
  call: Call;
  act: Action;
  addServer?: React.ReactNode;
  onCreated?: (task: Task, bindingFailed: boolean, check?: DiagnosticCheck) => void;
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
      accounts.find(a => a.status === "ACTIVE")?.id ??
      accounts[0]?.id ??
      "",
    remote_root_id: task?.remote_root_id ?? "",
    remote_root_path: task?.remote_root_path ?? "",
    local_root: task?.local_root ?? "",
    enabled: task?.enabled ?? true,
    incremental_cron_expr: null,
    ...taskSettingsDraft(task ?? defaultTaskSettings),
  };
}


export function TaskEditor({
  task,
  accounts,
  servers = [],
  call,
  act: after,
  addServer,
  onCreated,
}: { task?: Task; accounts: Account[]; servers?: Server[] } & Props) {
  if (!task) {
    return (
      <TaskCreateForm
        accounts={accounts}
        servers={servers}
        call={call}
        act={after}
        addServer={addServer}
        onCreated={onCreated}
      />
    );
  }
  return (
    <TaskEditForm task={task} accounts={accounts} call={call} act={after} />
  );
}

function TaskCreateForm({
  accounts,
  servers,
  call,
  act: after,
  addServer,
  onCreated,
}: {
  accounts: Account[];
  servers: Server[];
  call: Call;
  act: Action;
  addServer?: React.ReactNode;
  onCreated?: (task: Task, bindingFailed: boolean, check?: DiagnosticCheck) => void;
}) {
  const draft = useDraftForm(taskDraft(undefined, accounts));
  const v = draft.value;
  const named = useRef(false);
  const [outputEdited, setOutputEdited] = useState(false);
  const media = useDraftForm({
    bindings: [] as Binding[],
    checkOutput: true,
    prewarmAutoNew: true,
    prewarmScheduled: false,
  });
  const { bindings, prewarmAutoNew, prewarmScheduled } = media.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));

  const nas = usePollingQuery<Nas>(call, "/api/v1/settings/nas");
  const [savedNas, setSavedNas] = useState<Nas>();
  const current = savedNas ?? nas.data;
  const firstAddress = current && !current.host && !current.ip && !current.managed_videos;
  const [confirmedBase, setConfirmedBase] = useState("");
  const address = useDraftForm({
    ip: suggestedNasHost(),
    port: String(suggestedNasHost() && window.location.protocol === "http:" && window.location.port || current?.resolver_port || 10032),
  });
  const valid =
    !!current && !nas.error && (!firstAddress || !!address.value.ip.trim() || (!!current.base && confirmedBase === current.base)) &&
    bindings.every(b => !!b.library_id) &&
    v.name.trim().length > 0 &&
    v.account_id.length > 0 &&
    v.remote_root_id.trim().length > 0 &&
    v.remote_root_path.trim().length > 0 &&
    v.local_root.trim().length > 0;

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!valid || busy) return;
    if (v.remote_root_id === "0" && !await confirmAction("确认将整个网盘作为同步目录？首次扫描仍需手动发起。")) return;
    void act(async () => {
      const {
        account_id,
        remote_root_id,
        remote_root_path,
        local_root,
        ...settings
      } = v;
      if (firstAddress && address.value.ip.trim()) {
        const saved = await call<Nas>("/api/v1/settings/nas", "PUT", {
          ip: address.value.ip.trim(), resolver_port: Number(address.value.port),
          version: current.version,
        });
        setSavedNas(saved);
        address.reset(address.value);
      }
      if (!outputEdited && local_root) {
        // The suggested root is always one new child of the dedicated mount.
        // A collision requires explicit selection, never silently adopt a directory.
        await call("/api/v1/output-directories", "POST", {
          parent: "", name: local_root.slice("/media/".length),
        });
        setOutputEdited(true);
      }
      const saved = await call<Task>(`${base}/sync-tasks`, "POST", {
        ...settings,
        ...taskSettingsValues(v),
        name: v.name.trim(),
        incremental_cron_expr: null,
        account_id,
        remote_root_id,
        remote_root_path,
        local_root: local_root.trim(),
        prewarm: { auto_new: prewarmAutoNew, enabled: prewarmScheduled },
      });
      const warnings: string[] = [];
      let bindingFailed = false;
      if (bindings.length > 0) {
        try {
          await call(`${base}/sync-tasks/${saved.id}/servers`, "PUT", bindings);
        } catch {
          bindingFailed = true;
          warnings.push("媒体库绑定未保存，请重新选择并保存绑定");
        }
      }
      let check: DiagnosticCheck | undefined;
      if (media.value.checkOutput) {
        try {
          check = await probeOutput(call, saved);
        } catch {
          warnings.push("目录自检未完成，请重新自检");
        }
      }
      draft.reset(taskDraft(saved, accounts));
      media.reset(media.value);
      address.reset(address.value);
      onCreated?.(saved, bindingFailed, check);
      if (warnings.length) return `同步目录已创建，但${warnings.join("；")}`;
    }, "同步目录已创建，现在可选择目录执行首次扫描");
  }

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <Button
            variant="ghost"
            size="icon"
            type="button"
            aria-label="返回同步目录列表"
            onClick={() => navigate("tasks")}
          >
            <ArrowLeft size={16} />
          </Button>
          <div>
            <h2 className="text-lg font-semibold tracking-tight text-ink">
              新建同步目录
            </h2>
            <p className="text-xs text-muted">
              选择网盘目录和本地输出位置。创建后手动开始首次扫描。
            </p>
          </div>
        </div>

      </div>
      <form onSubmit={(e) => void submit(e)}>
        <fieldset disabled={busy} className="min-w-0 space-y-4">
        <Card title="同步目录">
          <FieldGrid>
            <DirectoryPicker
              accounts={accounts}
              value={v}
              call={call}
              onChange={(fields) => {
                const leaf = fields.remote_root_path.split("/").filter(Boolean).at(-1) || "";
                const safeLeaf = leaf && !/^(\.|\.\.)$|[\\\x00-\x1f]/.test(leaf) && leaf.trim() === leaf;
                draft.set({
                  ...v, ...fields,
                  local_root: outputEdited ? v.local_root : safeLeaf ? "/media/" + leaf : "",
                  name: named.current ? v.name : leaf.length <= 128 ? leaf : "",
                });
              }}
            />
            <Field>
              <span>同步目录名称</span>
              <Input
                required
                maxLength={128}
                placeholder="例如：电影库 / 剧集库"
                value={v.name}
                onChange={(e) => {
                  named.current = !!e.target.value.trim();
                  draft.set({ ...v, name: e.target.value });
                }}
              />
            </Field>
            <Field>
              <span>本地输出目录（容器内路径）</span>
              <Input
                required
                className="font-mono"
                placeholder="例如：/media/Movies"
                value={v.local_root}
                onChange={(e) => { setOutputEdited(!!e.target.value); draft.set({ ...v, local_root: e.target.value }); }}
              />
            </Field>
          </FieldGrid>
          {!outputEdited && v.local_root && <p className="text-xs text-muted wrap-anywhere">
            保存时新建 {v.local_root}。已有同名目录请通过「浏览本地目录」选择，或填写其他已有目录。
          </p>}
          <OutputPicker call={call} onSelect={local_root => { setOutputEdited(true); draft.set({...v,local_root}); }}/>
          <Switch label="创建后自检输出目录" checked={media.value.checkOutput}
            description="在已保存的目录内创建临时样本，验证写入、替换和清理。不会启动扫描。"
            onChange={checkOutput => media.set({...media.value, checkOutput})} />
          {v.remote_root_id === "0" && (
            <p className="mt-3 text-xs text-warn">当前选择整个网盘。只同步部分内容时，请先浏览目录。</p>
          )}
        </Card>

        {nas.error ? <p role="alert" className="text-sm text-warn">无法读取 NAS 地址。{nas.error}
          <Button type="button" variant="ghost" onClick={() => void nas.reload()}>重试</Button></p>
        : !current ? <p role="status">正在读取 NAS 地址…</p>
        : firstAddress ? <Card title="NAS 地址" description="创建时先保存全局地址，写入今后的 STRM 文件。请确认 Emby 或 Jellyfin 可以访问。">
          <FieldGrid>
            <Field><span>NAS IP 或内网主机名</span>
              <Input value={address.value.ip} placeholder="192.168.1.10 或 vane"
                onChange={e => { setConfirmedBase(""); address.set({...address.value, ip:e.target.value}); }} />
            </Field>
            <Field><span>STRM 解析端口</span>
              <Input required disabled={!address.value.ip.trim()} type="number" min={1} max={65535} value={address.value.port}
                onChange={e => address.set({...address.value, port:e.target.value})} />
            </Field>
          </FieldGrid>
          {!address.value.ip.trim() && current.base && <Switch
            label={"确认沿用当前取源地址 " + current.base}
            checked={confirmedBase === current.base}
            onChange={checked => setConfirmedBase(checked ? current.base : "")}
            description="只在取源端可访问这个地址时选择。跨容器不能使用回环地址。"
          />}
          <p className="text-xs text-muted wrap-anywhere">请确认实际映射端口，反向代理下请手动核对。示例 {address.value.ip.trim() ? "http://" + address.value.ip.trim() + ":" + address.value.port : current.base}/p/… 。创建即确认取源地址。默认仅允许本机回环。跨容器或设备取源时，请在「设置 → NAS 地址」添加媒体服务器的直连 IP。</p>
        </Card> : <p className="text-xs text-muted wrap-anywhere">STRM 解析地址 {current.base} · <a href="#/settings/nas">管理地址与取源权限</a></p>}
        <Card title="输出内容" description="只下载网盘已有的附属文件，不刮削或改写原文件。可在自定义过滤中逐项调整。">
          <MetadataPreset value={v.sync_options} onChange={options => draft.set({
            ...v, sync_options: {...v.sync_options, ...options},
          })} />
        </Card>

        <Card title="媒体库绑定" actions={addServer}
          description="绑定用于自动刷库和预热，可跳过。选中后自动读取列表。确认目标库后才会自动刷新。">
          {servers.length > 0 && <BindingFields localRoot={v.local_root} servers={servers} bindings={bindings} call={call}
            onChange={(bindings) => media.set({ ...media.value, bindings })} />}
        </Card>

        <Card>
          <div className="space-y-4">
            <details className="space-y-3" onInvalidCapture={(e) => { e.currentTarget.open = true; }}>
              <summary className="cursor-pointer text-sm font-medium text-ink">
                同步计划 · {v.enabled ? "创建后启用" : "创建后停用"}
              </summary>
              <div className="grid grid-cols-1 gap-4 border-t border-line pt-4 md:grid-cols-2">
                <div className="rounded-xl border border-line bg-subtle/25 p-3.5">
                  <Switch
                    checked={v.enabled}
                    onChange={(enabled) => draft.set({ ...v, enabled })}
                    label="创建后立即启用任务"
                    description="事件授权正常时自动处理变化。首次入库需手动选择目录。"
                  />
                </div>
              </div>
            </details>
            <details className="space-y-4 border-t border-line pt-4" onInvalidCapture={(e) => { e.currentTarget.open = true; }}>
              <summary className="cursor-pointer text-sm font-medium text-ink">
                自定义过滤 · {JSON.stringify(v.sync_options) === JSON.stringify(taskSettingsDraft(defaultTaskSettings).sync_options) ? "使用默认规则" : "已修改"}
              </summary>
              <SyncFilterFields value={v.sync_options} onChange={(sync_options) => draft.set({ ...v, sync_options })} />
            </details>
            <details className="space-y-3 border-t border-line pt-4">
              <summary className="cursor-pointer text-sm font-medium text-ink">
                播放预热 · 新片{prewarmAutoNew ? "自动预热" : "关闭"}，每日巡检{prewarmScheduled ? "开启" : "关闭"}
              </summary>
              <div className="space-y-3 rounded-xl border border-line bg-subtle/25 p-3.5">
                <Switch
                  checked={prewarmAutoNew}
                  onChange={(prewarmAutoNew) => media.set({ ...media.value, prewarmAutoNew })}
                  label="开启新入库视频自动预热（推荐）"
                  description="首次扫描和后续入库的新视频，会在已绑定的媒体库刷新后补齐时长和音视频轨道。未绑定时不会探测。"
                />
                <div className="border-t border-line/70 pt-3">
                  <Switch
                    checked={prewarmScheduled}
                    onChange={(prewarmScheduled) => media.set({ ...media.value, prewarmScheduled })}
                    label="开启每日定时巡检预热（北京时间 02:00）"
                    description="低速补齐存量缺失 MediaInfo，播放繁忙时自动让步"
                  />
                </div>
              </div>
            </details>
          </div>
        </Card>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <p className="text-xs text-muted">
            {bindings.length ? `绑定 ${bindings.length} 台媒体服务器` : "暂不绑定媒体服务器，可在创建后补充"}
          </p>
          <Button type="submit" loading={busy} disabled={!valid}>
            <Check size={14} />
            创建同步目录
          </Button>
        </div>
        </fieldset>
      </form>
    </div>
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
  const multiOutput = task.summary?.multi_output || !!task.source_task_id;
  const canMove = !multiOutput && task.has_records === false;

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
              incremental_cron_expr: null,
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
          }, "同步目录设置已保存");
        }}
      >
        <Card title="基础与调度设置">
          <div className="space-y-4">
            <FieldGrid>
              <Field>
                <span>同步目录名称</span>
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
                  description="停用后暂停事件处理，仍可手动同步。"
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
                  <OutputPicker call={call} onSelect={local_root => draft.set({...v,local_root})}/>
                </>
              ) : (
                <div className="flex items-start gap-2.5 rounded-xl border border-line bg-subtle/40 px-3.5 py-3 text-xs text-muted md:col-span-2">
                  <Lock size={14} className="mt-0.5 shrink-0" />
                  <div className="min-w-0 space-y-1">
                    <p className="font-medium text-secondary">
                      {multiOutput ? "多输出同步目录的所属账号与根目录已锁定" : "已有运行或托管文件记录，所属账号与根目录已锁定"}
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

          </div>
        </Card>

        <Card title="过滤规则、元数据与删除保护">
          <TaskSettings
            value={v}
            onChange={(next) => draft.set({ ...v, ...next })}
          />
          <div className="mt-4 flex justify-end border-t border-line pt-4">
            <Button loading={busy} disabled={!draft.dirty}>
              保存同步目录设置
            </Button>
          </div>
        </Card>

        <StickySaveBar
          dirty={draft.dirty}
          busy={busy}
          onReset={() => draft.reset(initial)}
          saveLabel="保存同步目录设置"
        />
      </form>

      <Card
        title="危险操作"
        description="删除配置、索引和入库凭据，释放同步目录。保留本地文件和网盘源文件，已有 STRM 仍可播放。"
      >
        <Button
          variant="danger"
          disabled={busy}
          onClick={async () => {
            if (
              !(await confirmAction(
                `永久删除同步任务「${task.name}」？若任务正在运行，将先停用并请求取消。未完成时会保留任务，请检查后重试。将释放 ${task.local_root} 并清除同步记录和入库凭据。文件保留，已有 STRM 仍可播放。`,
              ))
            )
              return;
            void act(async () => {
              await call(`${base}/sync-tasks/${task.id}` + (task.summary?.active_run ? "?stop=true" : ""), "DELETE");
              draft.reset(draft.value);
              navigate("tasks");
            }, "同步任务已删除");
          }}
        >
          {busy ? "正在等待任务结算…" : task.summary?.active_run ? "停止并删除同步任务" : "删除同步任务"}
        </Button>
      </Card>
    </div>
  );
}
