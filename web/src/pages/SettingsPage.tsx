import { OrganizerAiSettings } from "./storage/OrganizerAiSettings";
import type { OrganizerRules } from "./storage/organizer";
import { confirmAction } from "../components/ui/ConfirmDialog";
import { ApiKeysSection } from "./settings/ApiKeysSection";
import { NasMaintenance } from "./settings/NasMaintenance";
import { NasSettings } from "./settings/NasSettings";
import { PasswordSection } from "./settings/PasswordSection";
import { ResourceSection } from "./settings/ResourceSettings";
import { WebhookClients } from "../components/domain/WebhookClients";
import { useState } from "react";
import { client, type Task, type LibraryRequest } from "../api";
import { useConsole, usePageAction } from "../lib/console";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { duration, formatError } from "../lib/format";
import { navigate, useRoute } from "../lib/router";
import { resolveRoute } from "../lib/navigation";
import { Card } from "../components/ui/Card";
import { Button } from "../components/ui/Button";
import { DataList } from "../components/ui/DataList";
import { Input, PasswordInput, Select, FieldGrid, Field } from "../components/ui/FormControls";
import {
  NotificationsSection,
  RetentionSection,
} from "./settings/PolicySettings";
import {
  Cloud, Server, PlayCircle, Stethoscope, Sparkles,
  Bell,
  Network,
  BookOpen,
  Clock,
  Cpu,
  ShieldCheck,
  Webhook,
} from "lucide-react";

export type { Open115Settings } from "../components/domain/Open115AppIdInline";

const navItems = [
  { id: "storage/sources", label: "网盘账号", icon: Cloud },
  { id: "media/servers", label: "媒体服务器", icon: Server },
  { id: "nas", label: "NAS 地址", icon: Network },
  { id: "media/rules", label: "播放规则", icon: PlayCircle },
  { id: "settings/diagnostics", label: "链路自检", icon: Stethoscope },
  { id: "ai", label: "AI 服务", icon: Sparkles },
  { id: "security", label: "安全与密码", icon: ShieldCheck },
  { id: "notifications", label: "通知告警", icon: Bell },
  { id: "webhook", label: "API 与集成", icon: Webhook },
] as const;

const tools = [
  { id: "retention", label: "历史保留", icon: Clock },
  { id: "resources", label: "并发与后台容量", icon: Cpu },
  { id: "nodes", label: "服务状态", icon: Cpu },
  { id: "reference", label: "运维与备份参考", icon: BookOpen },
] as const;

export function SettingsPage() {
  const { call, overview } = useConsole();
  const route = useRoute();
  const tab = resolveRoute(route).sub;

  const tasks = usePollingQuery<Task[]>(
    call,
    tab === "webhook" ? "/api/v1/sync-tasks" : null,
  );
  function renderItem(item: (typeof navItems)[number] | (typeof tools)[number]) {
    const Icon = item.icon;
    const active = tab === item.id;
    return (
      <button
        key={item.id}
        type="button"
        aria-current={active ? "page" : undefined}
        onClick={() => navigate(item.id.includes("/") ? item.id : `settings/${item.id}`)}
        className={`inline-flex min-h-10 min-w-0 cursor-pointer items-center gap-1.5 rounded-lg px-2 py-2 text-left text-sm font-medium transition-colors ${
          active
            ? "bg-accent-soft font-semibold text-accent"
            : "text-muted hover:bg-subtle/60 hover:text-ink"
        }`}
      >
        <Icon size={15} className={active ? "text-accent" : "text-muted"} />
        <span>{item.label}</span>
      </button>
    );
  }

  return (
    <div className="grid grid-cols-1 gap-5 lg:grid-cols-[200px_minmax(0,1fr)]">
      <nav
        aria-label="系统设置导航"
        className="grid grid-cols-2 content-start gap-1 lg:grid-cols-1"
      >
        {navItems.map(renderItem)}
        <details key={tab} open={tools.some(item => item.id === tab)} className="col-span-full">
          <summary className="cursor-pointer rounded-lg px-2.5 py-2 text-sm font-medium text-secondary hover:bg-subtle">
            运维工具
          </summary>
          <div className="grid grid-cols-2 gap-1 lg:grid-cols-1">
            {tools.map(renderItem)}
          </div>
        </details>
      </nav>

      <div className="min-w-0 space-y-5">
        {tab === "nas" ? (
          <NasSettings />
        ) : tab === "ai" ? (
          <AiServices />
        ) : tab === "security" ? (
          <div className="space-y-5">
            <PasswordSection />
            <OrganizerWriteAccess />
            <ApiKeysSection />
          </div>
        ) : tab === "notifications" ? (
          <NotificationsSection />
        ) : tab === "resources" ? (
          <ResourceSection />
        ) : tab === "retention" ? (
          <RetentionSection />
        ) : tab === "webhook" ? (
          <WebhookTab
            key={route.query.toString()}
            tasks={tasks.data}
            reload={tasks.reload}
          />
        ) : tab === "nodes" ? (
          <>
            <Card title="核心服务状态">
              <DataList
                items={[
                  ["版本", overview?.health.version || "—"],
                  [
                    "状态",
                    overview?.health.status === "ok"
                      ? "在线"
                      : overview?.health.status || "—",
                  ],
                  ["数据库", overview?.health.database || "—"],
                  ["运行时长", duration(overview?.health.uptime_secs)],
                ]}
              />
            </Card>
          </>
        ) : (
          <div className="space-y-5">
            <NasMaintenance
              version={overview?.health.version}
              held={overview?.recovery?.held}
              mode={overview?.recovery?.mode}
            />
            <Reference />
          </div>
        )}
      </div>
    </div>
  );
}

function AiServices() {
  const { call } = useConsole();
  const [open, setOpen] = useState(false);
  return <Card title="AI 服务" description="配置整理策略可选用的命名接口。">
    <Button onClick={() => setOpen(true)}>AI 接口设置</Button>
    {open && <OrganizerAiSettings call={call} onClose={() => setOpen(false)} />}
  </Card>;
}

function OrganizerWriteAccess() {
  const { call, overview } = useConsole();
  const rules = usePollingQuery<OrganizerRules>(call, "/api/v1/organizer/rules");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const current = rules.data;
  const held = overview?.recovery?.held;
  const blocked = !overview || held || rules.loading || !!rules.error || typeof current?.web_enabled !== "boolean";
  async function toggle() {
    if (!current || busy || blocked) return;
    if (!current.web_enabled && !await confirmAction("开启全局整理写入？自动归档需逐个收件箱核对存量后再启用。")) return;
    setBusy(true);
    setError("");
    try {
      await call("/api/v1/organizer/write", "PUT", { enabled: !current.web_enabled, revision: current.write_revision });
    } catch (e) {
      setError(formatError(e));
    } finally {
      await rules.reload();
      setBusy(false);
    }
  }
  return <Card title="整理写入权限">
    <section aria-label="整理写入权限" className="space-y-3 text-sm">
      {current && <>
        <p><strong>{current.write_enabled ? "允许整理写入" : "仅预演"}</strong> · <span>全局写入 · {current.web_enabled ? "已开启" : "已关闭"}</span></p>
        <p>整理可能改名、移动文件或执行所选清理操作。重新开放写入后，自动归档需逐个收件箱核对存量。</p>
        <Button variant="secondary" loading={busy} disabled={blocked} onClick={() => void toggle()}>
          {current.web_enabled ? "关闭全局整理写入" : "开启全局整理写入"}
        </Button>
        {held && <p className="text-warn">维护或恢复保护中，暂不可更改整理写入权限。</p>}
      </>}
      {(error || rules.error) && <p role="alert" className="text-danger">{error || rules.error}</p>}
    </section>
  </Card>;
}

function WebhookTab({
  tasks,
  reload,
}: {
  tasks?: Task[];
  reload: () => Promise<void>;
}) {
  const activeTasks = (tasks || []);
  const [selectedId, setSelectedId] = useState("");
  const current =
    activeTasks.find((t) => t.id === selectedId) || activeTasks[0];

  return (
    <div className="space-y-5">
      <p className="text-sm text-secondary">在此管理定点入库 Webhook。其他接口的 API 密钥可在
        <a className="text-accent underline" href="#/settings/security">安全与密码</a> 中管理。
      </p>
      {activeTasks.length > 0 && current && (
        <div className="space-y-3">
          {activeTasks.length > 1 && (
            <Field className="max-w-sm">
              <span>选择管理凭据的同步目录</span>
              <Select
                value={current.id}
                onChange={(e) => setSelectedId(e.target.value)}
              >
                {activeTasks.map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name}（{t.remote_root_path}）
                  </option>
                ))}
              </Select>
            </Field>
          )}
          <WebhookClients
            key={current.id}
            taskId={current.id}
            taskName={current.name}
          />
        </div>
      )}
      <WebhookForm reload={reload} />
    </div>
  );
}

function WebhookForm({
  reload,
}: {
  reload: () => Promise<void>;
}) {
  const { signal } = useConsole();
  const { act } = usePageAction(reload);
  const [path, setPath] = useState(""),
    [key, setKey] = useState(""),
    [secret, setSecret] = useState(""),
    [busy, setBusy] = useState(false);

  return (
    <Card
      title="定点入库 Webhook 联调"
      description="使用任务专用凭据提交子目录，保存幂等键后再发送；回执丢失时用原键和原路径重试。"
    >
      <form
        className="space-y-4"
        onSubmit={async (e) => {
          e.preventDefault();
          const credential = secret.trim();
          setBusy(true);
          void act(async () => {
            try {
              const result = await client(credential, signal, undefined, key)<LibraryRequest>(
                "/api/v1/library/requests", "POST", { path },
              );
              setSecret("");
              navigate(`tasks/${result.task_id}/sync`, {
                request_id: result.request_id,
              });
            } finally {
              setBusy(false);
            }
          }, "入库请求已持久受理");
        }}
      >
        <FieldGrid cols={3}>
          <Field>
            <span>幂等键</span>
            <Input
              required
              maxLength={128}
              pattern="[!-~]{1,128}"
              className="font-mono"
              placeholder="已保存的上游事件唯一键"
              value={key}
              onChange={(e) => setKey(e.target.value)}
            />
          </Field>
          <Field>
            <span>远端目录路径</span>
            <Input
              required
              className="font-mono"
              placeholder="/Movies/2026 或相对路径"
              value={path}
              onChange={(e) => setPath(e.target.value)}
            />
          </Field>
          <Field>
            <span>任务专用调用凭据</span>
            <PasswordInput
              required
              autoComplete="off"
              className="font-mono"
              value={secret}
              onChange={(e) => setSecret(e.target.value)}
            />
          </Field>
        </FieldGrid>
        <div className="flex flex-wrap items-center justify-end gap-2">
          {secret && (
            <Button type="button" variant="ghost" size="sm" onClick={() => setSecret("")}>
              清空凭据
            </Button>
          )}
          <Button loading={busy}>提交目录入库请求</Button>
        </div>
      </form>
    </Card>
  );
}

function Reference() {
  const rows: [string, React.ReactNode][] = [
    [
      "115 OpenAPI App ID",
      <>
        在{" "}
        <a href="#/storage/drivers" className="text-accent hover:underline">
          网盘账号 → 驱动配置
        </a>{" "}
        管理（未配置时也可在添加网盘账号弹窗内快捷补填）
      </>,
    ],
    [
      "播放分流与改写",
      <>
        在{" "}
        <a href="#/media/rules" className="text-accent hover:underline">
          设置 → 播放规则
        </a>{" "}
        配置并实时草稿试跑
      </>,
    ],
    [
      "入库调用凭据",
      <>
        管理员为每个任务签发受限凭据；脚本通过{" "}
        <code className="font-mono text-ink">VANE_LIBRARY_TOKEN</code> 读取，不使用旧共享密钥。
      </>,
    ],
    [
      "内部解析来源",
      <a href="#/settings/nas" className="text-accent">在 NAS 地址中设置允许取源的设备</a>,
    ],
    [
      "Prometheus 指标",
      <>
        <code className="font-mono text-ink">GET /metrics</code>（默认要求 Admin Bearer）
      </>,
    ],
    [
      "停写备份",
      <>仅适用于独立 PostgreSQL 服务。先停止所有写入者，准备与数据库配套的独立 /data 快照，保持停写至备份结束。快照必须包含自动生成的 master.key，请妥善保管整套备份。
        <code className="mt-2 block font-mono text-ink">python3 deploy/backup.py create /私有备份目录 --data-snapshot /独立快照目录</code>
      </>,
    ],
    [
      "隔离恢复演练",
      <>仅适用于独立 PostgreSQL 服务。使用与备份配套的固定镜像。演练只核验数据，实际恢复还需要新的还原身份和写入准入核验。
        <code className="mt-2 block font-mono text-ink">python3 deploy/backup.py drill /备份包目录 --image 固定镜像ID</code>
      </>,
    ],
  ];

  return (
    <Card
      flush
      title="运维与备份参考"
      description="控制台保存的策略优先于启动配置。恢复默认值前，请先核对启动参数。"
    >
      <div className="divide-y divide-line">
        {rows.map(([label, content]) => (
          <details key={label} className="space-y-2 px-4 py-3">
            <summary className="cursor-pointer text-sm font-medium text-ink">{label}</summary>
            <div className="wrap-anywhere text-xs leading-relaxed text-secondary">{content}</div>
          </details>
        ))}
      </div>
    </Card>
  );
}
