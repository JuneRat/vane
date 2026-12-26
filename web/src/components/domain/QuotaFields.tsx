import { Field, Input } from "../ui/FormControls";

const quotaFields: Record<
  string,
  { label: string; min: number; max: number; step: string }
> = {
  list_qps: { label: "目录列举速率（次/秒）", min: 0.001, max: 100, step: "any" },
  downurl_qps: { label: "取链速率（次/秒）", min: 0.001, max: 100, step: "any" },
  qpm: { label: "每分钟取链上限", min: 1, max: 4294967295, step: "1" },
  qph: { label: "每小时取链上限", min: 1, max: 4294967295, step: "1" },
  p0_reserve_ratio: { label: "播放保留比例（0.35–0.90）", min: 0.35, max: 0.9, step: "any" },
  p2_max_hour_utilization: { label: "后台小时配额上限（0–1）", min: 0.001, max: 1, step: "any" },
  sync_cooldown_secs: { label: "同步冷却（秒）", min: 1, max: 86400, step: "1" },
  playback_cooldown_secs: { label: "播放冷却（秒）", min: 1, max: 86400, step: "1" },
};

export function QuotaFields({ values, onChange }: {
  values: Record<string, string>;
  onChange: (next: Record<string, string>) => void;
}) {
  return Object.entries(quotaFields).map(([key, field]) => (
    <Field key={key}>
      <span>{field.label}</span>
      <Input required type="number" className="font-mono" min={field.min} max={field.max}
        step={field.step} value={values[key] ?? ""}
        onChange={event => onChange({ ...values, [key]: event.target.value })} />
    </Field>
  ));
}
