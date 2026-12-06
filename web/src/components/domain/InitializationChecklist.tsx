import type { Overview, Task } from "../../api";
import type { Open115Settings } from "./Open115AppIdInline";
import { href } from "../../lib/router";
import { ButtonLink } from "../ui/Button";
import { Progress } from "../ui/Progress";
import { ArrowRight, CheckCircle2, Circle, Sparkles } from "lucide-react";

export function InitializationChecklist({
  overview,
  settings,
  tasks,
  error,
}: {
  overview: Overview;
  settings?: Open115Settings;
  tasks?: Task[];
  error: string;
}) {
  const unbound = tasks?.find((task) => task.summary?.server_count === "0");
  const unused = tasks?.find((task) => !task.has_records);
  const ready =
    !!tasks?.length &&
    tasks.every(
      (task) =>
        task.has_records && task.summary && task.summary.server_count !== "0",
    );
  const has = (key: string) =>
    overview.counts[key] === undefined ? undefined : overview.counts[key] !== "0";

  const steps = [
    {
      label: "配置存储驱动并接入网盘存储源",
      done:
        settings && has("accounts_total") !== undefined
          ? !!settings.app_id && !!has("accounts_total")
          : undefined,
      path: !settings?.app_id ? "storage/drivers" : "storage/sources",
      cta: !settings?.app_id ? "配置 115 驱动 App ID" : "添加存储源",
    },
    {
      label: "连接 Emby / Jellyfin 媒体服务器",
      done: has("servers_total"),
      path: "media/servers/new",
      cta: "添加媒体服务器",
    },
    {
      label: "创建同步任务并绑定媒体库",
      done:
        has("tasks_total") === false
          ? false
          : tasks
            ? tasks.length > 0 && tasks.every((t) => t.summary?.server_count !== "0")
            : undefined,
      path: unbound ? `tasks/${unbound.id}/media` : "tasks/new",
      cta: unbound ? "绑定媒体库" : "新建任务",
    },
    {
      label: "手动扫描首个测试目录，完成入库",
      done: tasks ? ready : undefined,
      path: unused ? `tasks/${unused.id}/sync` : "tasks",
      cta: "前往扫描",
    },
  ];

  if (!error && steps.every((step) => step.done)) return null;
  const doneCount = steps.filter((s) => s.done).length;
  const nextStep = steps.find((s) => !s.done);

  return (
    <section
      aria-label="初始化向导"
      className="rounded-xl border border-accent-line bg-surface p-4 shadow-panel md:p-5"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <Sparkles size={15} className="text-accent" />
            <h2 className="text-[15px] font-semibold text-ink">快速开始引导</h2>
            <span className="font-mono text-xs text-muted tabular-nums">
              {doneCount} / {steps.length}
            </span>
          </div>
          <p className="mt-0.5 text-xs text-muted">
            按顺序完成以下 4 步即可开始 302 直链播放，全部就绪后此卡片自动隐藏。
          </p>
        </div>
        {nextStep && (
          <ButtonLink variant="primary" size="sm" href={href(nextStep.path)}>
            {nextStep.cta}
            <ArrowRight size={13} />
          </ButtonLink>
        )}
      </div>

      <div className="mt-3">
        <Progress max={steps.length} value={doneCount} />
      </div>

      {error && (
        <p role="alert" className="mt-3 text-xs text-warn">
          初始化状态读取失败：{error}
        </p>
      )}

      <ol className="mt-3.5 grid grid-cols-1 gap-2 md:grid-cols-2 lg:grid-cols-4">
        {steps.map((step, index) => (
          <li
            key={step.label}
            className={`flex items-start gap-2.5 rounded-lg border px-3 py-2.5 text-xs transition-colors ${
              step.done
                ? "border-line bg-subtle/40 text-muted"
                : nextStep === step
                  ? "border-accent-line bg-accent-soft/40 text-ink"
                  : "border-line bg-surface text-secondary"
            }`}
          >
            {step.done ? (
              <CheckCircle2 size={15} className="mt-0.5 shrink-0 text-good" />
            ) : (
              <Circle size={15} className="mt-0.5 shrink-0 text-muted" />
            )}
            <div className="min-w-0 flex-1">
              <div className="font-medium leading-snug">
                <span className="mr-1 font-mono text-[11px] text-muted">
                  0{index + 1}
                </span>
                <span className={step.done ? "line-through" : ""}>{step.label}</span>
              </div>
              {!step.done && (
                <a
                  href={href(step.path)}
                  className="mt-1 inline-flex items-center gap-1 text-[11px] font-medium text-accent hover:underline"
                >
                  {step.cta}
                  <ArrowRight size={11} />
                </a>
              )}
            </div>
          </li>
        ))}
      </ol>
    </section>
  );
}
