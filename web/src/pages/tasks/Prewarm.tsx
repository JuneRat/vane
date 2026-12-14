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
  const { seconds } = useConsole();
  const endpoint = `${base}/sync-tasks/${taskId}/prewarm`;
  const query = usePollingQuery<PrewarmView>(call, endpoint, seconds);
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
  const [statusLabel, statusTone] =
    statuses[view.state.status] || [view.state.status, "neutral"];

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          <span>MediaInfo 预热</span>
          <Badge tone={statusTone} dot>
            {view.manual_requested ? "已排队" : statusLabel}
          </Badge>
          <HelpTip text="低速请求 Emby/Jellyfin 补齐缺失音视频轨与 HDR 信息，提升首次起播速度；走 P2 配额，播放繁忙时自动让步。若媒体服务开启 NFO Saver 且目录可写，可能触发服务器改写 NFO。" />
        </span>
      }
      description="提前探测媒体轨信息，跳过已有完整信息的条目"
      actions={
        <div className="flex items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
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
        {view.automatic_pending > 0 && <span>待自动预热 {view.automatic_pending}</span>}
        {view.state.warmed > 0 && <span>已补齐 {view.state.warmed}</span>}
        {view.state.skipped > 0 && <span>已跳过 {view.state.skipped}</span>}
        {view.state.failed > 0 && <Badge tone="danger">失败 {view.state.failed}</Badge>}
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
            description="仅针对事件、增量与定点触发新入库的视频自动探测，不回扫存量"
          />
          <div className="border-t border-line/70 pt-3">
            <Switch
              checked={v.enabled}
              onChange={(checked) => draft.set({ ...v, enabled: checked })}
              label="启用定时预热"
              description="按下方 UTC 计划低速巡检存量条目，补齐缺失的音视频轨"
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
            {draft.dirty ? "有未保存的预热更改" : "立即预热按已保存设置执行"}
          </span>
          <Button loading={busy} disabled={!draft.dirty}>
            保存预热设置
          </Button>
        </div>
      </form>
    </Card>
  );
}
