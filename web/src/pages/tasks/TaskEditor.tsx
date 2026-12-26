import { useConsole } from "../../lib/console";
import { EventReadiness, useTaskTabs } from "./TaskTabs";
import { WebhookClients } from "../../components/domain/WebhookClients";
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
import { ApiError, base, type Action, type Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { StickySaveBar } from "../../components/ui/StickySaveBar";
import { ArrowLeft, Check, Lock } from "lucide-react";

type Props = {
  mediaPanel?: React.ReactNode;
  showMedia?: boolean;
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

function safeOutputName(leaf:string) { return leaf && !/^(\.|\.\.)$|[\\\x00-\x1f]/.test(leaf) && leaf.trim() === leaf; }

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
  mediaPanel, showMedia,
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
    <TaskEditForm mediaPanel={mediaPanel} showMedia={showMedia} task={task} accounts={accounts} call={call} act={after} />
  );
}

function changes(v: TaskDraft, base: TaskDraft) {
  const safety = (d: TaskDraft) => [d.enabled,d.fsync_files,d.soft_delete_scans,d.max_component_bytes,d.delete_budget];
  return {
    core: v.name !== base.name || v.account_id !== base.account_id || v.remote_root_id !== base.remote_root_id || v.local_root !== base.local_root,
    content: JSON.stringify(v.sync_options) !== JSON.stringify(base.sync_options),
    advanced: JSON.stringify(safety(v)) !== JSON.stringify(safety(base)),
    media: false,
  };
}

function Content({v, change}: {v:TaskDraft; change:(value:TaskDraft)=>void}) {
  return <Card title="输出内容" description="只下载网盘已有的附属文件，不刮削或改写原文件。">
    <MetadataPreset value={v.sync_options} onChange={options => change({
      ...v, sync_options: {...v.sync_options, ...options},
    })} />
    <details className="mt-4 space-y-4 border-t border-line pt-4">
      <summary className="cursor-pointer text-sm font-medium text-ink">自定义过滤</summary>
      <SyncFilterFields value={v.sync_options} onChange={sync_options => change({...v,sync_options})} />
    </details>
  </Card>;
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
  const {taskSource} = useConsole();
  const [source] = useState(()=>taskSource.current?.key === parseRoute().query.get("from") ? taskSource.current : null);
  const initial = taskDraft(undefined, accounts);
  if (source && accounts.some(a=>a.id===source.accountId && a.token_version===source.version && a.status==="ACTIVE")) {
    initial.account_id=source.accountId;
    initial.remote_root_id=source.directory.id;
    initial.remote_root_path=source.directory.path;
    initial.name=source.directory.name.slice(0,128);
    if (safeOutputName(source.directory.name)) initial.local_root="/media/"+source.directory.name;
  }
  const draft = useDraftForm(initial);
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
  const [createdRoot, setCreatedRoot] = useState("");
  const [savedNas, setSavedNas] = useState<Nas>();
  const current = savedNas ?? nas.data;
  const firstAddress = current && !current.host && !current.ip && !current.managed_videos;
  const [editingAddress, editAddress] = useState(false);
  const [addressChanged, requireReview] = useState(false);
  const suggestion = suggestedNasHost();
  const compact = !editingAddress && suggestion && window.location.protocol === "http:" &&
    Number(window.location.port || 80) === (current?.resolver_port ?? 10032);
  const [confirmedBase, setConfirmedBase] = useState("");
  const address = useDraftForm({
    ip: suggestion,
    port: String(current?.resolver_port ?? 10032),
  });
  const diff = changes(v,draft.baseline);
  const {tab,tabs,reveal,setTab} = useTaskTabs("core", {
    ...diff, core:diff.core || address.dirty || !media.value.checkOutput,
    media: !!bindings.length,
  });
  const valid =
    !!current && !nas.error && !addressChanged && (!firstAddress || !!address.value.ip.trim() || (!!current.base && confirmedBase === current.base)) &&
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
        }).catch(async error => {
          if (error instanceof ApiError && error.status === 409) {
            setTab("core");
            requireReview(true);
            setConfirmedBase("");
            await nas.reload();
          }
          throw error;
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
        setCreatedRoot(local_root);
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
      {(savedNas || createdRoot) && <div role="status" className="rounded-xl border border-line bg-subtle p-3 text-sm wrap-anywhere">
        {savedNas && <p>已保存 NAS 地址 {savedNas.base}</p>}
        {createdRoot && <p>已新建输出目录 {createdRoot}</p>}
        {!busy && <p>同步目录尚未创建。核对后可继续提交，已完成的步骤不会重复执行。取消不会撤销以上变更。</p>}
      </div>}
      <form onInvalidCapture={reveal} onSubmit={(e) => void submit(e)}>
        <fieldset disabled={busy} className="min-w-0 space-y-4">
        {tabs}
        <div data-panel="core" hidden={tab !== "core"} className="space-y-4">
        <Card title="同步目录">
          <FieldGrid>
            <DirectoryPicker
              accounts={accounts}
              value={v}
              call={call}
              onChange={(fields) => {
                const leaf = fields.remote_root_path.split("/").filter(Boolean).at(-1) || "";
                const safeLeaf = safeOutputName(leaf);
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
            <Field className="md:col-span-2">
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

        {addressChanged && current && !nas.error && <p role="alert" className="text-sm text-warn wrap-anywhere">
          NAS 地址已变化，请核对最新配置 {current.base}
          <Button type="button" variant="secondary" onClick={()=>requireReview(false)}>已核对</Button>
        </p>}
        {nas.error ? <p role="alert" className="text-sm text-warn">无法读取 NAS 地址。{nas.error}
          <Button type="button" variant="ghost" onClick={() => void nas.reload()}>重试</Button></p>
        : !current ? <p role="status">正在读取 NAS 地址…</p>
        : firstAddress && compact ? <Card title="STRM 访问地址" description="请确认媒体服务器能够直接访问。创建时保存此地址。">
          <div className="flex flex-wrap items-center gap-3">
            <code>http://{suggestion}:{address.value.port}</code>
            <Button type="button" variant="secondary" onClick={()=>editAddress(true)}>修改</Button>
          </div>
        </Card>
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
          <p className="text-xs text-muted wrap-anywhere">请确认实际映射端口，反向代理下请手动核对。示例 {address.value.ip.trim() ? "http://" + address.value.ip.trim() + ":" + address.value.port : current.base}/p/… 。创建即确认取源地址。默认允许内网直连取源。仅在可信网络使用，可在「设置 → NAS 地址」限制来源。</p>
        </Card> : <p className="text-xs text-muted wrap-anywhere">STRM 解析地址 {current.base} · <a href="#/settings/nas">管理地址与取源权限</a></p>}
        </div>
        <div data-panel="content" hidden={tab !== "content"}><Content v={v} change={draft.set}/></div>
        <div data-panel="media" hidden={tab !== "media"} className="space-y-4">
        <Card title="媒体库绑定" actions={addServer}
          description="绑定用于自动刷库和预热，可跳过。选中后自动读取列表。确认目标库后才会自动刷新。">
          {servers.length > 0 && <BindingFields localRoot={v.local_root} servers={servers} bindings={bindings} call={call}
            onChange={(bindings) => media.set({ ...media.value, bindings })} />}
        </Card>

        {!!bindings.length &&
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
            </details>}
        </div>
        <div data-panel="advanced" hidden={tab !== "advanced"}>
          <Card title="同步与高级">
            <EventReadiness account={accounts.find(a=>a.id===v.account_id)}/>
            <Switch checked={v.enabled} onChange={enabled=>draft.set({...v,enabled})}
              label="创建后立即启用任务" description="首次入库需手动选择目录。" />
            <TaskSettings value={v} onChange={next=>draft.set({...v,...next})}/>
          </Card>
        </div>
        <div className="sticky bottom-[calc(4.5rem+env(safe-area-inset-bottom))] z-20 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-line bg-surface p-3 shadow-float md:bottom-4">
          <p className="text-xs text-muted">
            {bindings.length ? `绑定 ${bindings.length} 台媒体服务器` : "暂不绑定媒体服务器，可在创建后补充"}
          </p>
          {!bindings.every(b=>!!b.library_id) && <Button type="button" variant="ghost" onClick={()=>setTab("media")}>请确认目标媒体库</Button>}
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
  task, mediaPanel, showMedia,
  accounts,
  call,
  act: after,
}: {
  task: Task;
  mediaPanel?: React.ReactNode;
  showMedia?: boolean;
  accounts: Account[];
  call: Call;
  act: Action;
}) {
  const initial = taskDraft(task, accounts);
  const draft = useDraftForm(initial);
  const v = draft.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  const multiOutput = task.summary?.multi_output || !!task.source_task_id;
  const {tab,tabs,reveal,visitedMedia,visitedAdvanced} = useTaskTabs(showMedia ? "media" : "core", changes(v,draft.baseline));
  const canMove = !multiOutput && task.has_records === false;

  return (
    <div className="space-y-5">
      {tabs}
      <form onInvalidCapture={reveal}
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
        <div data-panel="core" hidden={tab !== "core"}>
        <Card title="核心配置">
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

        </div>
        <div data-panel="content" hidden={tab !== "content"}><Content v={v} change={draft.set}/></div>
        <div data-panel="advanced" hidden={tab !== "advanced"}>
          <Card title="同步与高级">
            <EventReadiness account={accounts.find(a=>a.id===v.account_id)}/>
              <div className="rounded-xl border border-line bg-subtle/25 p-3">
                <Switch
                  checked={v.enabled}
                  onChange={(enabled) => draft.set({ ...v, enabled })}
                  label="启用此同步任务"
                  description="停用后暂停事件处理，仍可手动同步。"
                />
              </div>

            <TaskSettings value={v} onChange={next=>draft.set({...v,...next})}/>
          </Card>
        </div>
        <StickySaveBar
          dirty={draft.dirty}
          busy={busy}
          onReset={() => draft.reset(initial)}
          saveLabel="保存同步目录设置"
        />
      </form>

      {visitedMedia && <div hidden={tab !== "media"}>{mediaPanel}</div>}
      <div hidden={tab !== "advanced"} className="space-y-5">
      {(visitedAdvanced || tab === "advanced") && <WebhookClients taskId={task.id} taskName={task.name}/>}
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
    </div>
  );
}
