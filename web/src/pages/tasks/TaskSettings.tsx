import { useState } from "react";
import { Input, Select, Textarea, FieldGrid, Field } from "../../components/ui/FormControls";
import { RulePreview } from "../../components/RulePreview";
import { useRulePreview } from "../../hooks/useRulePreview";
import { useConsole } from "../../lib/console";
import {
  numberDraft,
  numberValues,
  numberValue,
  type NumberDraft,
} from "../../lib/forms";
import type { Task, Thresholds, SyncOptions } from "../../api";
type Settings = Pick<
  Task,
  "soft_delete_scans" | "max_component_bytes" | "fsync_files" | "delete_budget" | "sync_options"
>;
export const defaultTaskSettings: Settings = {
  soft_delete_scans: 2,
  max_component_bytes: 240,
  fsync_files: false,
  sync_options: {
    exclude_dirs: [], exclude_files: [], min_video_bytes: 10 * 1024 * 1024,
    download_nfo: true, download_subtitles: true, download_images: true,
  },
  delete_budget: {
    video: { max_count: 50, min_count: 5, percent: 1 },
    meta: { max_count: 200, min_count: 20, percent: 5 },
  },
};
export type TaskSettingsDraft = {
  soft_delete_scans: string;
  max_component_bytes: string;
  fsync_files: boolean;
  sync_options: Omit<SyncOptions, "exclude_dirs" | "exclude_files" | "min_video_bytes"> & {
    exclude_dirs: string;
    exclude_files: string;
    min_video_bytes: string;
  };
  delete_budget: {
    video: NumberDraft<Thresholds>;
    meta: NumberDraft<Thresholds>;
  };
};
export function taskSettingsDraft(settings: Settings): TaskSettingsDraft {
  const options = settings.sync_options ?? defaultTaskSettings.sync_options;
  return {
    sync_options: {
      ...options,
      exclude_dirs: options.exclude_dirs.join("\n"),
      exclude_files: options.exclude_files.join("\n"),
      min_video_bytes: String(options.min_video_bytes / (1024 * 1024)),
    },
    fsync_files: settings.fsync_files ?? defaultTaskSettings.fsync_files,
    soft_delete_scans: String(
      settings.soft_delete_scans ?? defaultTaskSettings.soft_delete_scans,
    ),
    max_component_bytes: String(
      settings.max_component_bytes ?? defaultTaskSettings.max_component_bytes,
    ),
    delete_budget: {
      video: numberDraft(
        settings.delete_budget?.video ??
          defaultTaskSettings.delete_budget.video,
      ),
      meta: numberDraft(
        settings.delete_budget?.meta ?? defaultTaskSettings.delete_budget.meta,
      ),
    },
  };
}
export function taskSettingsValues(draft: TaskSettingsDraft): Settings {
  return {
    sync_options: syncOptionsValues(draft.sync_options),
    fsync_files: draft.fsync_files,
    soft_delete_scans: numberValue(draft.soft_delete_scans),
    max_component_bytes: numberValue(draft.max_component_bytes),
    delete_budget: {
      video: numberValues(draft.delete_budget.video),
      meta: numberValues(draft.delete_budget.meta),
    },
  };
}
function syncOptionsValues(draft: TaskSettingsDraft["sync_options"]): SyncOptions {
  const rules = (text: string) => text.split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
  const mib = numberValue(draft.min_video_bytes);
  if (mib < 0 || mib > 1048576) throw new Error("最小视频体积须为 0–1048576 MiB");
  return { ...draft, exclude_dirs: rules(draft.exclude_dirs), exclude_files: rules(draft.exclude_files), min_video_bytes: Math.round(mib * 1024 * 1024) };
}

type FilterResult = {
  included: boolean;
  category: "VIDEO" | "NFO" | "SUBTITLE" | "IMAGE" | null;
  decision:
    | { reason: "included" | "unsupported_extension" | "metadata_disabled" }
    | { reason: "excluded_directory"; pattern: string; component: string }
    | { reason: "excluded_file"; pattern: string }
    | { reason: "video_too_small"; minimum_bytes: number };
};
function filterReason(result: FilterResult): string {
  const decision = result.decision;
  switch (decision.reason) {
    case "included": return "通过当前过滤规则";
    case "unsupported_extension": return "扩展名不在当前运行配置的支持列表中";
    case "metadata_disabled": return "该类元数据的下载开关已关闭";
    case "excluded_directory": return `目录「${decision.component}」命中排除规则「${decision.pattern}」`;
    case "excluded_file": return `文件名命中排除规则「${decision.pattern}」`;
    case "video_too_small": return `视频小于最小体积 ${decision.minimum_bytes} 字节`;
  }
}
function SyncFilterPreview({ options }: { options: TaskSettingsDraft["sync_options"] }) {
  const { call } = useConsole();
  const [sample, setSample] = useState({ kind: "file", directory: "", name: "Movie.mkv", size_bytes: "10485760" });
  const preview = useRulePreview<FilterResult>(call, "/api/v1/previews/sync-filter", { options, sample });
  const update = (changes: Partial<typeof sample>) => setSample({ ...sample, ...changes });
  const category = preview.result?.category;
  const labels = { VIDEO: "视频", NFO: "NFO", SUBTITLE: "字幕", IMAGE: "图片" };
  return <RulePreview title="试跑同步过滤" description="使用当前未保存的过滤设置与运行中的扩展名配置，只判断本条样例。不会扫描网盘；通过过滤仍需后续权限、文件冲突与下载检查。" busy={preview.busy} error={preview.error} run={() => void preview.run(() => {
    if (sample.kind === "file" && (!/^\d{1,20}$/.test(sample.size_bytes) || BigInt(sample.size_bytes) > 18446744073709551615n)) throw new Error("样例大小须为 0–18446744073709551615 的整数字节数");
    return { sync_options: syncOptionsValues(options), sample: sample.kind === "directory" ? { kind: "directory", path: sample.directory } : sample };
  })}>
    <FieldGrid>
      <Field>样例类型<Select aria-label="样例类型" value={sample.kind} onChange={(event) => update({ kind: event.target.value })}><option value="file">文件</option><option value="directory">目录</option></Select></Field>
      <Field>样例目录（相对任务根）<Input autoComplete="off" value={sample.directory} maxLength={4096} placeholder="Movies/Extras；留空为根目录" onChange={(event) => update({ directory: event.target.value })} /></Field>
      {sample.kind === "file" && <>
        <Field>样例文件名<Input autoComplete="off" value={sample.name} maxLength={255} onChange={(event) => update({ name: event.target.value })} /></Field>
        <Field>样例大小（字节）<Input inputMode="numeric" autoComplete="off" value={sample.size_bytes} maxLength={20} onChange={(event) => update({ size_bytes: event.target.value })} /></Field>
      </>}
    </FieldGrid>
    {preview.result && <p role="status" className="wrap-anywhere text-sm text-ink"><strong>{preview.result.included ? "纳入" : "跳过"}{category ? ` · ${labels[category]}` : ""}</strong>：{filterReason(preview.result)}</p>}
  </RulePreview>;
}
function Budget({
  name,
  label,
  value,
  onChange,
}: {
  name: string;
  label: string;
  value: NumberDraft<Thresholds>;
  onChange: (value: NumberDraft<Thresholds>) => void;
}) {
  return (
    <fieldset className="my-4 min-w-0 border-0 p-0">
      <legend className="font-semibold">{label}删除预算</legend>
      <FieldGrid>
        {(
          [
            ["max_count", "数量上限", 4294967295],
            ["min_count", "比例规则起算数量", value.max_count],
            ["percent", "比例阈值（%）", 100],
          ] as const
        ).map(([key, title, max]) => (
          <Field key={key}>
            {label} · {title}
            <Input
              required
              type="number"
              name={name + "_" + key}
              min={0}
              max={max}
              step={1}
              value={value[key]}
              onChange={(e) => onChange({ ...value, [key]: e.target.value })}
            />
          </Field>
        ))}
      </FieldGrid>
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        待删数量超过 {value.max_count}，或超过 {value.min_count} 且占比大于{" "}
        {value.percent}%，本次任务全部删除转为人工审批。
      </small>
    </fieldset>
  );
}
export function TaskSettings({
  value,
  onChange,
}: {
  value: TaskSettingsDraft;
  onChange: (value: TaskSettingsDraft) => void;
}) {
  return (
    <details
      className="my-3.5 rounded-lg border border-line p-3.5"
      onInvalidCapture={(e) => {
        e.currentTarget.open = true;
      }}
    >
      <summary className="cursor-pointer py-2 font-semibold text-ink focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent">
        高级设置 · 同步过滤、元数据与删除保护
      </summary>
      <FieldGrid>
        {([
          ["exclude_dirs", "排除目录名", "@eaDir\nExtras\n花絮"],
          ["exclude_files", "排除文件名", "*预告片*\nsample*"],
        ] as const).map(([key, title, placeholder]) => (
          <Field key={key}>
            {title}（每行一条）
            <Textarea aria-label={`${title}（每行一条）`} value={value.sync_options[key]} placeholder={placeholder}
              onChange={(e) => onChange({ ...value, sync_options: { ...value.sync_options, [key]: e.target.value } })} />
          </Field>
        ))}
        <Field>
          最小视频体积（MiB）
          <Input required type="number" min={0} max={1048576} step="any"
            value={value.sync_options.min_video_bytes}
            onChange={(e) => onChange({ ...value, sync_options: { ...value.sync_options, min_video_bytes: e.target.value } })} />
        </Field>
      </FieldGrid>
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        名称忽略大小写，支持 * 和 ?；目录规则匹配任意层级。设为 0 可保留短视频。新规则排除的已有托管文件会保留。
      </small>
      {([
        ["download_nfo", "下载网盘 NFO"],
        ["download_subtitles", "下载网盘字幕"],
        ["download_images", "下载网盘图片"],
      ] as const).map(([key, label]) => (
        <Field inline key={key}>
          <Input type="checkbox" checked={value.sync_options[key]}
            onChange={(e) => onChange({ ...value, sync_options: { ...value.sync_options, [key]: e.target.checked } })} />
          {label}
        </Field>
      ))}
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        关闭全部元数据下载后，只生成视频 .strm，适合使用本地 Emby / TMM 刮削。
      </small>
      <SyncFilterPreview options={value.sync_options} />
      <p className="my-2.5 wrap-anywhere text-muted text-xs">
        仅完整且无错误的全量扫描推进缺失计数。视频与元数据任一预算超限，整批删除都会冻结待审。
      </p>
      <FieldGrid>
        <Field>
          连续缺失扫描次数
          <Input
            required
            name="soft_delete_scans"
            type="number"
            min={1}
            max={2147483647}
            step={1}
            value={value.soft_delete_scans}
            onChange={(e) =>
              onChange({ ...value, soft_delete_scans: e.target.value })
            }
          />
        </Field>
        <Field>
          文件名单段上限（字节）
          <Input
            required
            name="max_component_bytes"
            type="number"
            min={32}
            max={255}
            step={1}
            value={value.max_component_bytes}
            onChange={(e) =>
              onChange({
                ...value,
                max_component_bytes: e.target.value,
              })
            }
          />
        </Field>
      </FieldGrid>
      <Field inline>
        <Input
          name="fsync_files"
          type="checkbox"
          checked={value.fsync_files}
          onChange={(e) =>
            onChange({ ...value, fsync_files: e.target.checked })
          }
        />
        每个文件写入后同步到磁盘
      </Field>
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        逐文件同步提高落盘保证，也会增加磁盘写入开销。加密共享目录可按文件系统限制降低文件名长度。
      </small>
      <Budget
        name="video"
        label="视频"
        value={value.delete_budget.video}
        onChange={(video) =>
          onChange({
            ...value,
            delete_budget: { ...value.delete_budget, video },
          })
        }
      />
      <Budget
        name="meta"
        label="元数据"
        value={value.delete_budget.meta}
        onChange={(meta) =>
          onChange({
            ...value,
            delete_budget: { ...value.delete_budget, meta },
          })
        }
      />
    </details>
  );
}
