import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { Field, FieldGrid, Input } from "../../components/ui/FormControls";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { PolicySyncBanner, usePoliciesQuery, type Policies } from "./PolicySettings";
import type { Call } from "../../api";

const fields = [
  ["cloud_qps", "全部网盘请求上限（次/秒）", 0.01, 100, 0.01],
  ["playback_reserve", "播放预留比例（0.35–0.90）", 0.35, 0.9, 0.01],
  ["read_qps", "列表、详情、资料查询（次/秒）", 0.01, 100, 0.01],
  ["downurl_qps", "获取直链（次/秒）", 0.01, 100, 0.01],
  ["write_qps", "移动、改名、云下载写入（次/秒）", 0.01, 100, 0.01],
  ["auth_qps", "扫码、授权轮询、凭据刷新（次/秒）", 0.01, 100, 0.01],
  ["event_qps", "事件与当前位置查询（次/秒）", 0.01, 100, 0.01],
  ["content_qps", "附属文件下载（次/秒）", 0.01, 100, 0.01],
  ["cloud_background_in_flight", "后台网盘在途请求上限", 1, 16, 1],
  ["cloud_playback_in_flight", "播放网盘在途请求上限", 1, 16, 1],
  ["sync_running", "同步并发上限", 1, 16, 1],
  ["organizer_running", "整理并发上限", 1, 16, 1],
  ["organizer_unfinished", "未结束整理记录上限", 1, 1024, 1],
  ["organizer_waiting", "整理等待队列上限", 0, 64, 1],
  ["organizer_wait_secs", "整理最长等待（秒）", 1, 30, 1],
  ["prewarm_running", "预热并发上限", 1, 16, 1],
  ["refresh_running", "刷库并发上限", 1, 16, 1],
] as const;
export type Resources = Record<(typeof fields)[number][0], number>;
type LaneUsage = { running: number; waiting: number; limit: number; waiting_limit: number; closed: boolean };
export type ResourceUsage = Record<"sync" | "organizer" | "prewarm" | "refresh", LaneUsage>;

export function ResourceSection() {
  const { data, error, reload, call } = usePoliciesQuery();
  return <div className="space-y-4">
    <PolicySyncBanner value={data} error={error} onReload={() => void reload()} />
    {data?.resources && <ResourceEditor data={data} call={call} reload={reload} />}
  </div>;
}
const draftValues = (values: Resources) => Object.fromEntries(fields.map(([key]) => [key, String(values[key])])) as Record<keyof Resources, string>;
function ResourceEditor({ data, call, reload }: { data: Policies; call: Call; reload: () => Promise<unknown> }) {
  const draft = useDraftForm({ version: data.resources.version, values: draftValues(data.resources.value) });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) => draft.reset({ version: saved.resources.version, values: draftValues(saved.resources.value) });
  const labels = { sync: "同步", organizer: "整理", prewarm: "预热", refresh: "刷库" };
  return <>
    <Card title="网盘请求与后台容量">
      <details className="space-y-4">
        <summary className="cursor-pointer text-sm font-medium">
          调整限流与并发 · 每秒最多 {data.resources.value.cloud_qps} 次请求，播放预留 {Math.round(data.resources.value.playback_reserve * 100)}%
          {draft.dirty && " · 未保存"}
        </summary>
        <p className="text-xs text-muted">当前使用{data.resources.source === "database" ? "自定义配置" : "启动配置"}。所有账号共享上限，各账号限额同时生效。修改仅影响后续请求，不限制播放器直连流量。</p>
      <form className="space-y-4" onSubmit={(event) => {
        event.preventDefault();
        void act(async () => {
          const values = {} as Resources;
          for (const [key, label, min, max, step] of fields) {
            const value = draft.value.values[key].trim() === "" ? NaN : Number(draft.value.values[key]);
            if (!Number.isFinite(value) || value < min || value > max || (step === 1 && !Number.isInteger(value))) throw new Error(`${label}须在 ${min}–${max} 范围内`);
            values[key] = value;
          }
          reset(await call<Policies>("/api/v1/settings/policies/resources", "PUT", { expected_version: draft.value.version, value: values }));
        }, "网盘限流与后台容量已保存");
      }}>
        <FieldGrid>{fields.map(([key, label, min, max, step]) => <Field key={key}>
          <span>{label}</span>
          <Input aria-label={label} required disabled={busy} type="number" min={min} max={max} step={step} value={draft.value.values[key]} onChange={(event) => draft.set({ ...draft.value, values: { ...draft.value.values, [key]: event.target.value } })} />
        </Field>)}</FieldGrid>
        <p className="text-xs text-muted">整理请求先等待容量，满额或超时会明确拒绝。等待期间尚未受理，重启后需重新提交；已创建的执行记录保留，云端写入仍需显式恢复。</p>
        <div className="flex flex-wrap justify-end gap-2">
          {data.resources.source === "database" && <Button type="button" variant="secondary" disabled={busy} onClick={() => void act(async () => {
            if (!(await confirmAction("恢复启动配置将删除这组数据库覆盖，并立即使用当前加载的启动配置。"))) return "";
            reset(await call<Policies>("/api/v1/settings/policies/resources", "DELETE", { expected_version: draft.value.version }));
          }, "已恢复启动配置")}>恢复启动配置</Button>}
          <Button loading={busy} disabled={!draft.dirty}>保存限流与容量</Button>
        </div>
      </form>
      </details>
    </Card>
    {data.resource_usage && <Card title="后台容量使用情况" description="在途和等待数会随页面轮询更新；目录互斥等约束仍可能降低实际并发。">
      <p className="mb-3 text-sm">未结束整理记录：{data.organizer_backlog?.used ?? 0} / {data.organizer_backlog?.limit ?? data.resources.value.organizer_unfinished}。完成或显式终止后释放名额；取消和待核对记录继续计入。</p>
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">{(Object.keys(labels) as (keyof ResourceUsage)[]).map(key => {
        const lane = data.resource_usage[key];
        return <div key={key} className="rounded-lg border border-line p-3 text-sm"><p>{labels[key]}</p><p>在途 {lane.running} / {lane.limit}</p><p>等待 {lane.waiting} / {lane.waiting_limit}</p>{lane.closed && <p>准入已关闭</p>}</div>;
      })}</div>
    </Card>}
  </>;
}
