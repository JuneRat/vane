import { Input, Field, FieldGrid, Switch, HelpTip } from "../../components/ui/FormControls";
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
import { Badge, type Tone } from "../../components/ui/Badge";
import { Card } from "../../components/ui/Card";
import { Flame, RefreshCw } from "lucide-react";

const statuses: Record<string, [string, Tone]> = {
  IDLE: ["空闲", "neutral"],
  RUNNING: ["预热中", "info"],
  WAITING: ["等待重试", "warn"],
  COMPLETED: ["本轮完成", "good"],
  PARTIAL: ["达本轮上限", "warn"],
  ERROR: ["本轮失败", "danger"],
};

type Props = { taskId: string; call: Call; act: Action; revision?: number };

export function Prewarm({ taskId, call, act, revision = 0 }: Props) {
  const { seconds, idlePaused } = useConsole();
  const endpoint = `${base}/sync-tasks/${taskId}/prewarm`;
  const query = usePollingQuery<PrewarmView>(call, endpoint,
    view => seconds || (idlePaused && view?.state.status === "RUNNING" ? 10 : 0));
  const { reload } = query;
  useEffect(() => {
    if (revision) void reload();
  }, [revision, reload]);
  if (!query.data)
    return (
      <Card title="MediaInfo 预热">
        <p
          className="py-4 text-xs text-muted"
          role={query.error ? "alert" : "status"}
        >
          {query.error || "正在读取预热设置…"}
        </p>
      </Card>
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
  const disabled = busy || view.manual_requested || ["RUNNING", "WAITING"].includes(view.state.status);
  const { backfill } = view.state;
  const total = (key: "checked" | "warmed" | "skipped" | "failed") =>
    view.state[key] + (backfill?.[key] ?? 0);
  const [statusLabel, statusTone] =
    statuses[view.state.status] || [view.state.status, "neutral"];

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          <span>MediaInfo 预热</span>
          <Badge tone={statusTone} dot>
            {view.manual_requested && view.state.status === "IDLE" ? "手动预热已排队" : "手动与定时 · " + statusLabel}
          </Badge>
          <HelpTip text="低速请求 Emby/Jellyfin 补齐缺失时长和音视频轨道。播放繁忙时自动让步。若媒体服务开启 NFO Saver 且目录可写，可能触发服务器改写 NFO。" />
        </span>
      }
      description="自动预热只处理新入库的视频。「立即预热一次」检查一批。「补齐存量」从头分批检查绑定库，跳过信息完整的影片，遍历完成后停止。"
      actions={
        <div className="flex flex-wrap items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            type="button"
            disabled={disabled}
            onClick={() => void act(() => call(endpoint + "/run?all=true", "POST"), "存量补热已排队")}
          >
            补齐存量
          </Button>
          <Button
            variant="secondary"
            size="sm"
            type="button"
            disabled={disabled}
            onClick={() =>
              void act(
                () => call(endpoint + "/run", "POST"),
                "单次预热已排队，按已保存设置执行",
              )
            }
          >
            <Flame size={13} />
            立即预热一次
          </Button>
          <Button
            variant="ghost"
            size="icon"
            type="button"
            aria-label="刷新预热状态"
            onClick={() => void reload()}
          >
            <RefreshCw size={13} />
          </Button>
        </div>
      }
    >
      {error && (
        <p className="mb-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn" role="alert">
          预热状态刷新失败，显示上次数据：{error}
        </p>
      )}

      <div className="mb-4 flex flex-wrap gap-2 text-xs text-muted">
        <div className="flex w-full flex-wrap items-center gap-2 rounded-lg bg-subtle p-3">
          <span className="font-medium text-ink">新片自动预热 · {view.config.auto_new ? "已开启" : "已关闭"}</span>
          <span>待处理 {view.automatic_pending}</span>
          <span>已补齐 {view.automatic_warmed}</span>
          <span>已跳过 {view.automatic_skipped}</span>
          {view.automatic_failed > 0 && <>
            <Badge tone="danger">失败 {view.automatic_failed}</Badge>
            <Button type="button" size="sm" variant="secondary" disabled={busy}
              onClick={() => void act(() => call(endpoint + "/retry", "POST"), "失败项已重新排队")}>
              重试失败项
            </Button>
          </>}
          <span className="w-full">按影片和媒体服务器分别计数，保存预热设置后重新统计。</span>
        </div>
        <span>{backfill ? `存量补热 · 累计已检查 ${total("checked")}` : `手动与定时 · 本轮已检查 ${view.state.checked} / ${view.config.max_items}`}</span>
        {total("warmed") > 0 && <span>已补齐 {total("warmed")}</span>}
        {total("skipped") > 0 && <span>已跳过 {total("skipped")}</span>}
        {total("failed") > 0 && <Badge tone="danger">失败 {total("failed")}</Badge>}
        {view.next_run_at && <span>下次定时 {date(view.next_run_at)}</span>}
        {view.state.message && <p className="w-full wrap-anywhere">{view.state.message}</p>}
      </div>

      <form
        className="space-y-4"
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
        <div className="space-y-3 rounded-xl border border-line bg-subtle/20 p-3.5">
          <Switch
            checked={v.auto_new}
            onChange={(checked) => draft.set({ ...v, auto_new: checked })}
            label="新入库视频自动预热"
            description="含首次扫描和后续完整扫描。媒体库刷新后按间隔探测，播放期间自动让步。"
          />
          <div className="border-t border-line/70 pt-3">
            <Switch
              checked={v.enabled}
              onChange={(checked) => draft.set({ ...v, enabled: checked })}
              label="启用定时预热"
              description="按下方 UTC 计划低速巡检存量条目，补齐缺失的时长和音视频轨"
            />
          </div>
        </div>

        {v.enabled && <Schedule
            name="cron"
            label="预热"
            value={v.cron_expr}
            onChange={(cron_expr) => draft.set({ ...v, cron_expr })}
            required
          />}
        <details className="space-y-3" onInvalidCapture={(e) => { e.currentTarget.open = true; }}>
          <summary className="cursor-pointer text-sm text-muted">探测频率与每轮上限</summary>
          <FieldGrid>
            <Field>
              <span>探测间隔（秒，10–3600）</span>
              <Input
                required
                type="number"
                className="font-mono"
                min={10}
                max={3600}
                value={v.interval_secs}
                onChange={(e) =>
                  draft.set({ ...v, interval_secs: e.target.value })
                }
              />
            </Field>
            <Field>
              <span>每轮最多检查条目（1–1000）</span>
              <Input
                required
                type="number"
                className="font-mono"
                min={1}
                max={1000}
                value={v.max_items}
                onChange={(e) => draft.set({ ...v, max_items: e.target.value })}
              />
            </Field>
          </FieldGrid>
        </details>

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
          <span className="text-xs text-muted">
            {draft.dirty ? "保存会取消现有预热队列，并重置统计" : "立即预热按已保存设置执行"}
          </span>
          <Button loading={busy} disabled={!draft.dirty}>
            保存预热设置
          </Button>
        </div>
      </form>
    </Card>
  );
}
