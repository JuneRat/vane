import { Input, Field, FieldGrid } from "../../components/ui/FormControls";
import { numberValue } from "../../lib/forms";
import { useEffect } from "react";
import {
  base,
  date,
  type Action,
  type Call,
  type PrewarmView,
} from "../../api";
import { Schedule } from "../../components/domain/SchedulePicker";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { useConsole } from "../../lib/console";
import { Button } from "../../components/ui/Button";

const statuses: Record<string, string> = {
  IDLE: "尚未运行",
  RUNNING: "运行中",
  WAITING: "等待重试",
  COMPLETED: "本轮完成",
  PARTIAL: "达到本轮上限",
  ERROR: "本轮失败",
};
type Props = { taskId: string; call: Call; act: Action; revision?: number };
export function Prewarm({ taskId, call, act, revision = 0 }: Props) {
  const { seconds } = useConsole();
  const endpoint = `${base}/sync-tasks/${taskId}/prewarm`;
  const query = usePollingQuery<PrewarmView>(call, endpoint, seconds);
  const { reload } = query;
  useEffect(() => {
    if (revision) void reload();
  }, [revision, reload]);
  if (!query.data)
    return (
      <p
        className="my-2.5 wrap-anywhere text-muted"
        role={query.error ? "alert" : "status"}
      >
        {query.error || "正在读取预热设置…"}
      </p>
    );
  return (
    <PrewarmForm
      key={taskId}
      view={query.data}
      error={query.error}
      endpoint={endpoint}
      call={call}
      after={act}
      invalidate={query.invalidate}
      reload={query.reload}
    />
  );
}
const prewarmDraft = (config: PrewarmView["config"]) => ({
  ...config,
  interval_secs: String(config.interval_secs),
  max_items: String(config.max_items),
});
function PrewarmForm({
  view,
  error,
  endpoint,
  call,
  after,
  invalidate,
  reload,
}: {
  view: PrewarmView;
  error: string;
  endpoint: string;
  call: Call;
  after: Action;
  invalidate: () => void;
  reload: () => Promise<void>;
}) {
  const draft = useDraftForm(prewarmDraft(view.config)),
    v = draft.value;
  const { act, busy } = useAsyncAction(async () => {
    await reload();
    await after(async () => {}, "");
  });
  return (
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-label="MediaInfo 预热"
    >
      <h3 className="my-3 text-[15px] font-semibold">MediaInfo 预热</h3>
      <p className="my-2.5 wrap-anywhere text-muted">
        按计划补齐音视频轨，跳过信息完整的条目。播放繁忙或配额不足时等待。
      </p>
      <details className="my-3.5">
        <summary className="cursor-pointer py-2 font-semibold text-ink focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent">
          媒体文件写入注意事项
        </summary>
        <p className="my-2.5 wrap-anywhere text-muted text-xs">
          开启 Emby/Jellyfin 的 NFO Saver 后，预热请求可能触发服务器改写 NFO
          并移除自定义注释。需要保留原文件时，请关闭保存器或将媒体目录只读挂载给媒体服务器。
        </p>
      </details>
      {error && (
        <p className="my-2.5 wrap-anywhere text-muted" role="alert">
          预热状态刷新失败，显示上次数据：{error}
        </p>
      )}
      <form
        className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
        onSubmit={(e) => {
          e.preventDefault();
          void act(async () => {
            invalidate();
            const saved = await call<PrewarmView>(endpoint, "PUT", {
              ...v,
              interval_secs: numberValue(v.interval_secs),
              max_items: numberValue(v.max_items),
            });
            draft.reset(prewarmDraft(saved.config));
          }, "预热设置已保存");
        }}
      >
        <div className="flex flex-wrap items-center gap-x-6">
          <Field inline>
            <Input
              type="checkbox"
              checked={v.enabled}
              onChange={(e) => draft.set({ ...v, enabled: e.target.checked })}
            />
            启用定时预热
          </Field>
          <Field inline>
            <Input type="checkbox" checked={v.auto_new} onChange={(e) => draft.set({ ...v, auto_new: e.target.checked })} />
            新入库视频自动预热（事件、增量和路径触发）
          </Field>
        </div>
        <FieldGrid>
          <Schedule
            name="cron"
            label="预热"
            value={v.cron_expr}
            onChange={(cron_expr) => draft.set({ ...v, cron_expr })}
            required
          />
          <div className="grid gap-3.5">
            <Field>
              探测间隔（秒）
              <Input
                required
                type="number"
                min={10}
                max={3600}
                value={v.interval_secs}
                onChange={(e) =>
                  draft.set({ ...v, interval_secs: e.target.value })
                }
              />
            </Field>
            <Field>
              每轮最多检查条目
              <Input
                required
                type="number"
                min={1}
                max={1000}
                value={v.max_items}
                onChange={(e) => draft.set({ ...v, max_items: e.target.value })}
              />
            </Field>
          </div>
        </FieldGrid>
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          默认 UTC 18:00（北京时间次日
          02:00）。关闭后停止后续探测，正在处理的请求可能完成。
        </small>
        <div className="my-3 flex flex-wrap items-center gap-2.5">
          <Button loading={busy}>保存预热设置</Button>
          <Button
            variant="secondary"
            type="button"
            disabled={
              busy ||
              view.manual_requested ||
              ["RUNNING", "WAITING"].includes(view.state.status)
            }
            onClick={() =>
              void act(
                () => call(endpoint + "/run", "POST"),
                "单次预热已排队，按已保存设置执行",
              )
            }
          >
            立即预热一次
          </Button>
          <Button
            variant="secondary"
            type="button"
            onClick={() => void reload()}
          >
            刷新预热状态
          </Button>
        </div>
        {draft.dirty && (
          <small className="block font-normal wrap-anywhere text-xs text-muted">
            有未保存的修改
          </small>
        )}
      </form>
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        立即预热使用已保存设置，保留定时开关；上轮刚结束时仍等待间隔或失败退避。需先启用任务并绑定媒体服务器。
      </small>
      <p className="my-2.5 wrap-anywhere text-muted">
        {view.manual_requested && "单次预热已排队 / 执行中 · "}
        自动预热待处理 {view.automatic_pending} ·
        {statuses[view.state.status] || view.state.status} · 已检查{" "}
        {view.state.checked} · 已补齐 {view.state.warmed} · 已跳过{" "}
        {view.state.skipped} · 失败 {view.state.failed}
        <br />
        {view.state.message}
        <br />
        下次调度：{date(view.next_run_at)}
      </p>
    </section>
  );
}
