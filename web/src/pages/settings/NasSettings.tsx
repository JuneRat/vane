import { confirmAction } from "../../components/ui/ConfirmDialog";
import { useEffect, useState } from "react";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { Field, Input, Textarea } from "../../components/ui/FormControls";
import { Button } from "../../components/ui/Button";
import { Progress } from "../../components/ui/Progress";

const modes = { lan: "仅限内网", allowlist: "指定来源", loopback: "仅限本机" } as const;
type ResolverMode = keyof typeof modes;
export type Nas = { resolver_mode: ResolverMode; proxy_port: number; resolver_sources?: string[]; resolver_port?: number; managed_videos?: number; ip: string | null; host?: string | null; base: string; version: string | null };
type TaskMigration = {
  task_id: string;
  task_name: string;
  local_root: string;
  status: "ok" | "busy" | "root_unavailable";
  scanned: number;
  already_current: number;
  eligible: number;
  rewritten: number;
  missing: number;
  conflicts: number;
  errors: number;
  conflict_samples: string[];
};
type MigrationReport = {
  dry_run: boolean;
  target_base: string;
  tasks: TaskMigration[];
  total_scanned: number;
  already_current: number;
  eligible: number;
  rewritten: number;
  missing: number;
  conflicts: number;
  errors: number;
};
type MigrationProgress = {
  total_tasks: number;
  completed_tasks: number;
  current_task_name: string | null;
  total_videos: number;
  scanned: number;
  already_current: number;
  eligible: number;
  rewritten: number;
  missing: number;
  conflicts: number;
  errors: number;
};
type MigrationJob = {
  job_id: string;
  status: "running" | "completed" | "failed";
  dry_run: boolean;
  target_base: string;
  progress: MigrationProgress;
  report: MigrationReport | null;
  error: string | null;
  started_at: string;
  finished_at: string | null;
};

const endpoint = "/api/v1/settings/nas";
const migrationJobsEndpoint = "/api/v1/settings/nas/strm-migration/jobs";
const migrationLatestEndpoint = "/api/v1/settings/nas/strm-migration/jobs/latest";

export function suggestedNasHost() {
  const host = window.location.hostname;
  return /^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.)\d/.test(host) &&
    /^\d+\.\d+\.\d+\.\d+$/.test(host) ? host : "";
}

export function NasSettings() {
  const { call } = useConsole();
  const { data, error, reload } = usePollingQuery<Nas>(call, endpoint);
  const { act, busy } = useAsyncAction(reload);
  const [draft, setDraft] = useState<{ ip: string; port: string; mode: ResolverMode; sources: string; version: string | null } | null>(null);
  const [job, setJob] = useState<MigrationJob | null>(null);

  const hasManagedVideos = (data?.managed_videos ?? 0) > 0;
  const latestQuery = usePollingQuery<{ job: MigrationJob | null }>(
    call,
    hasManagedVideos || job ? migrationLatestEndpoint : null,
    job?.status === "running" ? 1 : 0,
  );

  useEffect(() => {
    if (latestQuery.data?.job) {
      setJob(latestQuery.data.job);
    }
  }, [latestQuery.data]);

  const suggestion = suggestedNasHost();
  const currentSavedHost = data?.host ?? data?.ip ?? null;
  const ip = draft?.ip ?? currentSavedHost ?? suggestion;
  const savedPort = data?.resolver_port ?? 10032;
  const port = draft?.port ?? String(savedPort);
  const savedSources = (data?.resolver_sources ?? []).join("\n");
  const savedMode = data?.resolver_mode ?? (savedSources ? "allowlist" : currentSavedHost ? "loopback" : "lan");
  const mode = draft?.mode ?? savedMode;
  const sources = draft?.sources ?? savedSources;
  const entries = sources.split(/[\s,]+/).filter(Boolean);
  const networks = entries.filter(source => {
    const [address, prefix] = source.split("/");
    return prefix !== undefined && Number(prefix) < (address.includes(":") ? 128 : 32);
  });
  const stale = draft && draft.version !== data?.version;

  const activeJob = job && data && job.target_base === data.base ? job : null;
  const running = activeJob?.status === "running";
  const activeMigration = activeJob?.status === "completed" ? activeJob.report : null;

  const update = (change: Partial<Pick<NonNullable<typeof draft>, "ip" | "port" | "mode" | "sources">>) =>
    setDraft({ ip, port, sources, mode, version: draft ? draft.version : data?.version ?? null, ...change });
  const invalidList = mode === "allowlist" && entries.length === 0;
  const unchanged = ip.trim() === currentSavedHost && Number(port) === savedPort &&
    mode === savedMode && (mode !== "allowlist" || sources === savedSources);

  return <div className="space-y-5">
    <Card title="NAS 地址" description="填写 Emby 或 Jellyfin 能直连的 NAS 内网地址或同网 Docker 服务名。">
      {error && <p role="alert">{error}</p>}
      {data && <form className="space-y-4" onSubmit={event => {
        event.preventDefault();
        if (stale || invalidList || !ip.trim()) return;
        void act(async () => {
          const count = data.managed_videos || 0;
          if ((ip.trim() !== currentSavedHost || Number(port) !== savedPort) && count && !await confirmAction(`已有 ${count} 条受管视频记录。新地址仅用于后续生成的 STRM，旧地址不可达时已有影片可能无法播放。保存后可使用下方「受管 STRM 地址迁移」批量更新历史文件。`, {ackLabel:"我了解旧 STRM 不会自动更新，确认变更地址。"})) return "";
          await call(endpoint, "PUT", { ip: ip.trim(), resolver_port: Number(port), resolver_mode: mode, resolver_sources: mode === "allowlist" ? entries : [], version: data.version, ...(count ? {confirmed_videos:count} : {}) });
          setDraft(null);
          setJob(null);
        }, "NAS 地址已保存");
      }}>
        <div className="space-y-2">
          <Field>
            <span>NAS IP 或内网主机名</span>
            <Input required className="font-mono" value={ip} placeholder="如 192.168.1.100、100.64.1.2、vane 或 nas.local" disabled={busy}
              onChange={e => update({ip: e.target.value})} />
          </Field>
          <div className="flex flex-wrap items-center gap-2 text-xs">
            <span className="text-muted">快捷填入：</span>
            {suggestion && (
              <Button type="button" size="sm" variant="secondary" disabled={busy} onClick={() => update({ip: suggestion})}>
                当前访问 IP（{suggestion}）
              </Button>
            )}
            <Button type="button" size="sm" variant="secondary" disabled={busy} onClick={() => update({ip: "vane"})}>
              同网 Docker 服务名（vane）
            </Button>
          </div>
        </div>
        <Field>
          <span>STRM 解析端口</span>
          <Input type="number" min={1} max={65535} required value={port} disabled={busy}
            onChange={e => update({port: e.target.value})} />
        </Field>
        <p className="text-sm text-muted">默认复用管理端口 10032；若自定义了宿主映射（如 30032:10032）或单独启用了解析端口，请填实际宿主端口。保存不会修改 Docker 配置。</p>
        <p className="text-sm text-secondary wrap-anywhere">当前解析地址 {data.base}</p>
        <p className="text-sm text-muted">已有 STRM 不会自动改写。修改后请确认媒体服务器仍能访问旧地址，必要时使用下方批量迁移。</p>
        <details className="rounded-lg border border-line p-3 text-sm">
          <summary className="cursor-pointer font-medium">高级设置 · 内部取源（{modes[mode]}）</summary>
          <fieldset className="mt-3 space-y-3" disabled={busy}>
            <legend className="sr-only">内部取源访问范围</legend>
            {(Object.keys(modes) as ResolverMode[]).map(value => (
              <label key={value} className="flex items-center gap-2">
                <input type="radio" name="resolver_mode" value={value} checked={mode === value}
                  onChange={() => update({mode: value})} />
                {modes[value]}
              </label>
            ))}
            {mode === "lan" && <p className="text-muted">允许私网设备和 Docker 容器直连取源。共享网络建议选择「指定来源」。</p>}
            {mode === "loopback" && <p className="text-muted">只允许本机回环地址。其他容器无法预热或转码取源。</p>}
            {mode === "allowlist" && <>
              <Field>
                <span>允许内部取源的 IP 或 CIDR</span>
                <Textarea className="font-mono text-sm" rows={3} value={sources}
                  placeholder={"192.168.1.101\n172.18.0.3"}
                  onChange={e => update({sources: e.target.value})} />
              </Field>
              <p className="text-muted">至少填写一个媒体服务器直连 IP 或私网网段，每行一个。本机回环始终允许。</p>
              {networks.length > 0 && <p role="status" className="text-warn wrap-anywhere">
                将允许这些网段内的全部私网设备取源：{networks.join("、")}。只需一台时请填写单个 IP。
              </p>}
            </>}
            {mode !== "loopback" && <p className="text-warn">获准设备知道 UID 和播放键后可绕过媒体用户权限取源，包括未同步文件。共用 NAT 出口的设备可能获得相同权限。</p>}
          </fieldset>
        </details>
        <p className="text-xs text-muted">仅在可信网络使用，请勿公开管理端口或 /p/。手机和电视无需加入取源列表。</p>
        {stale && <p role="alert">地址已更新，当前草稿无法直接保存。
          <Button type="button" variant="secondary" disabled={busy || !!error} onClick={() => setDraft(null)}>
            放弃草稿并使用最新地址
          </Button>
        </p>}
        <Button type="submit" disabled={busy || !!stale || !ip.trim() || !port || invalidList || unchanged}>保存 NAS 地址</Button>
      </form>}
    </Card>

    {data && (hasManagedVideos || !!activeJob) && <Card
      title="受管 STRM 地址迁移"
      description="更换 NAS 地址或解析端口后，可在后台异步预览并安全批量改写历史受管 STRM 到当前地址，支持万级大库实时进度追踪。仅改写强指纹匹配的受管文件，第三方修改或符号链接一律原样保留。"
    >
      <div className="space-y-4">
        <div className="flex flex-wrap items-center gap-2">
          <Button
            type="button"
            variant="secondary"
            disabled={busy || running}
            loading={running && activeJob?.dry_run}
            onClick={() => void act(async () => {
              const started = await call<MigrationJob>(migrationJobsEndpoint, "POST", { dry_run: true });
              setJob(started);
            }, "已启动 STRM 迁移预览")}
          >
            预览待迁移 STRM
          </Button>
          <Button
            type="button"
            disabled={busy || running || !activeMigration || !activeMigration.dry_run || activeMigration.eligible === 0}
            loading={running && !activeJob?.dry_run}
            onClick={() => void act(async () => {
              if (!activeMigration) return "";
              const confirmed = await confirmAction(
                `将把 ${activeMigration.eligible} 个历史受管 STRM 原子改写为 ${activeMigration.target_base}。非受管文件、被手工修改的文件与符号链接会自动跳过并原样保留。`,
                { ackLabel: "确认仅改写受管 STRM 为当前解析地址。" },
              );
              if (!confirmed) return "";
              const started = await call<MigrationJob>(migrationJobsEndpoint, "POST", { dry_run: false });
              setJob(started);
            }, "已启动 STRM 后台批量改写")}
          >
            执行批量改写
          </Button>
        </div>

        {running && activeJob && (
          <div role="status" className="space-y-2.5 rounded-xl border border-accent-line bg-accent-soft/35 p-3.5 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Badge tone="info" dot>{activeJob.dry_run ? "正在预览扫描…" : "正在后台改写…"}</Badge>
                {activeJob.progress.current_task_name && (
                  <span className="font-medium text-ink">当前任务：{activeJob.progress.current_task_name}</span>
                )}
              </div>
              <span className="font-mono text-muted tabular-nums">
                任务 {activeJob.progress.completed_tasks} / {activeJob.progress.total_tasks} · 文件 {activeJob.progress.scanned}
                {activeJob.progress.total_videos > 0 ? ` / ${activeJob.progress.total_videos}` : ""}
              </span>
            </div>
            <Progress
              value={activeJob.progress.scanned}
              max={Math.max(1, activeJob.progress.total_videos || activeJob.progress.scanned || 1)}
              tone="accent"
            />
            <p className="text-secondary">
              最新 {activeJob.progress.already_current} · {activeJob.dry_run ? `待迁移 ${activeJob.progress.eligible}` : `已改写 ${activeJob.progress.rewritten}`} · 缺失 {activeJob.progress.missing} · 冲突 {activeJob.progress.conflicts} · 异常 {activeJob.progress.errors}
            </p>
          </div>
        )}

        {activeJob?.status === "failed" && (
          <p role="alert" className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger wrap-anywhere">
            迁移任务异常中止：{activeJob.error || "未知错误"}。已改写的文件保持原子一致，可重新预览后继续。
          </p>
        )}

        {activeMigration && <div className="space-y-3 rounded-xl border border-line bg-subtle/25 p-3.5 text-sm">
          <div className="flex flex-wrap items-center gap-2">
            <Badge tone={activeMigration.dry_run ? "accent" : "good"}>
              {activeMigration.dry_run ? "预览结果（未写入）" : "执行完成"}
            </Badge>
            <span className="font-mono text-xs text-muted wrap-anywhere">目标：{activeMigration.target_base}</span>
          </div>
          <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 text-xs">
            <p>已扫描：<strong className="font-mono">{activeMigration.total_scanned}</strong></p>
            <p>已是最新：<strong className="font-mono">{activeMigration.already_current}</strong></p>
            <p>{activeMigration.dry_run ? "待迁移" : "已改写"}：<strong className="font-mono">{activeMigration.dry_run ? activeMigration.eligible : activeMigration.rewritten}</strong></p>
            <p>缺失文件：<strong className="font-mono">{activeMigration.missing}</strong></p>
            <p>冲突跳过：<strong className="font-mono">{activeMigration.conflicts}</strong></p>
            <p>读写异常：<strong className="font-mono">{activeMigration.errors}</strong></p>
          </div>
          {!activeMigration.dry_run && activeMigration.rewritten > 0 && (
            <p className="text-xs text-muted">提示：改写完成后，如 Emby / Jellyfin 仍缓存旧播放路径，可在对应媒体库执行一次扫描刷新。</p>
          )}
          {activeMigration.tasks.length > 0 && (
            <div className="space-y-2 border-t border-line/70 pt-2.5 text-xs">
              {activeMigration.tasks.map((task) => (
                <div key={task.task_id} className="space-y-1">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-medium">{task.task_name}</span>
                    <Badge tone={task.status === "ok" ? "neutral" : "warn"}>
                      {task.status === "ok" ? "已完成" : task.status === "busy" ? "同步中已跳过" : "挂载目录不可用"}
                    </Badge>
                  </div>
                  <p className="text-muted">
                    扫描 {task.scanned} · 最新 {task.already_current} · {activeMigration.dry_run ? `待迁移 ${task.eligible}` : `已改写 ${task.rewritten}`} · 缺失 {task.missing} · 冲突 {task.conflicts}
                  </p>
                  {task.conflict_samples.length > 0 && (
                    <p className="font-mono text-warn wrap-anywhere">
                      跳过样本：{task.conflict_samples.join("、")}
                    </p>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>}
      </div>
    </Card>}
  </div>;
}
