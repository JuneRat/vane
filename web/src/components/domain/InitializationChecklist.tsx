import type { Overview, Task } from "../../api";
import type { Open115Settings } from "../../pages/SettingsPage";
import { href } from "../../lib/router";
import { Badge } from "../ui/Badge";
import { ButtonLink } from "../ui/Button";
import { Card } from "../ui/Card";

export function InitializationChecklist({ overview, settings, tasks, error }: {
  overview: Overview;
  settings?: Open115Settings;
  tasks?: Task[];
  error: string;
}) {
  const unbound = tasks?.find((task) => task.summary?.server_count === "0");
  const unused = tasks?.find((task) => !task.has_records);
  const ready = !!tasks?.length && tasks.every((task) =>
    task.has_records && task.summary && task.summary.server_count !== "0");
  const has = (key: string) => overview.counts[key] === undefined ? undefined : overview.counts[key] !== "0";
  const steps = [
    { label: "配置 115 App ID", done: settings ? !!settings.app_id : undefined, path: "settings" },
    { label: "添加 115 账号", done: has("accounts_total"), path: "accounts" },
    { label: "添加 Emby / Jellyfin", done: has("servers_total"), path: "servers/new" },
    { label: "创建同步任务", done: has("tasks_total"), path: "tasks/new" },
    { label: "绑定媒体服务器并执行首次手动扫描", done: tasks ? ready : undefined,
      path: unbound ? `tasks/${unbound.id}/media` : unused ? `tasks/${unused.id}/sync` : "tasks" },
  ];
  if (!error && steps.every((step) => step.done)) return null;
  return <Card title="初始化检查清单" description="完成配置后，手动扫描 / 开始首次入库；全部就绪后自动隐藏。">
    {error && <p role="alert" className="mb-3 text-sm text-warn">初始化状态读取失败：{error}</p>}
    <ol className="divide-y divide-line">
      {steps.map((step, index) => <li key={step.path + index} className="flex flex-wrap items-center gap-2 py-2">
        <span className="text-xs text-muted">{index + 1}.</span>
        <span className="min-w-0 flex-1 text-sm">{step.label}</span>
        <Badge tone={step.done ? "good" : "neutral"}>{step.done ? "已完成" : step.done === undefined ? "待确认" : "待完成"}</Badge>
        {!step.done && <ButtonLink href={href(step.path)} aria-label={step.label}>前往</ButtonLink>}
      </li>)}
    </ol>
  </Card>;
}
