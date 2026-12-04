import { Input, Textarea, FieldGrid, Field } from "../../components/ui/FormControls";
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
  const rules = (text: string) => text.split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
  return {
    sync_options: {
      ...draft.sync_options,
      exclude_dirs: rules(draft.sync_options.exclude_dirs),
      exclude_files: rules(draft.sync_options.exclude_files),
      min_video_bytes: Math.round(numberValue(draft.sync_options.min_video_bytes) * 1024 * 1024),
    },
    fsync_files: draft.fsync_files,
    soft_delete_scans: numberValue(draft.soft_delete_scans),
    max_component_bytes: numberValue(draft.max_component_bytes),
    delete_budget: {
      video: numberValues(draft.delete_budget.video),
      meta: numberValues(draft.delete_budget.meta),
    },
  };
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
            <Textarea value={value.sync_options[key]} placeholder={placeholder}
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
