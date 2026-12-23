import { useState } from "react";
import {
  Input,
  Select,
  Textarea,
  FieldGrid,
  Field,
  Switch,
  HelpTip,
} from "../../components/ui/FormControls";
import { Badge } from "../../components/ui/Badge";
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
  | "soft_delete_scans"
  | "max_component_bytes"
  | "fsync_files"
  | "delete_budget"
  | "sync_options"
>;

export const defaultTaskSettings: Settings = {
  soft_delete_scans: 2,
  max_component_bytes: 240,
  fsync_files: false,
  sync_options: {
    exclude_dirs: [],
    exclude_files: [],
    min_video_bytes: 10 * 1024 * 1024,
    download_nfo: false,
    download_subtitles: true,
    download_images: false,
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
  sync_options: Omit<
    SyncOptions,
    "exclude_dirs" | "exclude_files" | "min_video_bytes"
  > & {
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

function syncOptionsValues(
  draft: TaskSettingsDraft["sync_options"],
): SyncOptions {
  const rules = (text: string) =>
    text
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);
  const mib = numberValue(draft.min_video_bytes);
  if (mib < 0 || mib > 1048576)
    throw new Error("最小视频体积须为 0–1048576 MiB");
  return {
    ...draft,
    exclude_dirs: rules(draft.exclude_dirs),
    exclude_files: rules(draft.exclude_files),
    min_video_bytes: Math.round(mib * 1024 * 1024),
  };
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
    case "included":
      return "通过当前过滤规则";
    case "unsupported_extension":
      return "扩展名不在当前支持列表中";
    case "metadata_disabled":
      return "该类元数据的下载开关已关闭";
    case "excluded_directory":
      return `目录「${decision.component}」命中排除规则「${decision.pattern}」`;
    case "excluded_file":
      return `文件名命中排除规则「${decision.pattern}」`;
    case "video_too_small":
      return `视频小于最小体积 ${decision.minimum_bytes} 字节`;
  }
}

type Downloads = Pick<SyncOptions, "download_nfo" | "download_images" | "download_subtitles">;

export function MetadataPreset({value, onChange}: {
  value: Downloads;
  onChange: (options: Downloads) => void;
}) {
  const {download_nfo: nfo, download_images: images, download_subtitles: subtitles} = value;
  const selected = nfo !== images || (nfo && !subtitles) ? "custom"
    : nfo ? "all" : subtitles ? "subtitles" : "video";
  return <Field>
    <span>同步内容</span>
    <Select aria-label="同步内容" value={selected} onChange={event => {
      const preset = event.target.value;
      onChange({
        download_nfo: preset === "all",
        download_images: preset === "all",
        download_subtitles: preset !== "video",
      });
    }}>
      <option value="subtitles">STRM 和字幕</option>
      <option value="all">同时下载网盘 NFO 和图片</option>
      <option value="video">仅生成 STRM</option>
      {selected === "custom" && <option value="custom" disabled>自定义组合</option>}
    </Select>
  </Field>;
}

export function SyncFilterFields({
  value,
  onChange,
}: {
  value: TaskSettingsDraft["sync_options"];
  onChange: (next: TaskSettingsDraft["sync_options"]) => void;
}) {
  return (
    <div className="space-y-4">
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
        {(
          [
            ["download_nfo", "下载 NFO", "同步网盘中的 .nfo 刮削信息"],
            ["download_subtitles", "下载字幕", "同步外挂字幕文件"],
            ["download_images", "下载图片", "同步海报/背景等图片"],
          ] as const
        ).map(([key, label, desc]) => (
          <div
            key={key}
            className="rounded-xl border border-line bg-subtle/25 p-3"
          >
            <Switch
              checked={value[key]}
              onChange={(checked) => onChange({ ...value, [key]: checked })}
              label={label}
              description={desc}
            />
          </div>
        ))}
      </div>

      <FieldGrid>
        {(
          [
            ["exclude_dirs", "排除目录名（每行一条）", "@eaDir\nExtras\n花絮"],
            ["exclude_files", "排除文件名（每行一条）", "*预告片*\nsample*"],
          ] as const
        ).map(([key, title, placeholder]) => (
          <Field key={key}>
            <span className="inline-flex items-center gap-1.5">
              {title}
              <HelpTip text="忽略大小写，支持 * 和 ? 通配符；目录规则匹配任意祖先层级。" />
            </span>
            <Textarea
              aria-label={title}
              className="font-mono text-xs"
              value={value[key]}
              placeholder={placeholder}
              onChange={(e) => onChange({ ...value, [key]: e.target.value })}
            />
          </Field>
        ))}
      </FieldGrid>

      <Field className="max-w-xs">
        <span className="inline-flex items-center gap-1.5">
          最小视频体积（MiB）
          <HelpTip text="小于此大小的视频不生成 .strm；设为 0 可保留短视频。" />
        </span>
        <Input
          required
          type="number"
          className="font-mono"
          min={0}
          max={1048576}
          step="any"
          value={value.min_video_bytes}
          onChange={(e) =>
            onChange({ ...value, min_video_bytes: e.target.value })
          }
        />
      </Field>

      <SyncFilterPreview options={value} />
    </div>
  );
}

function SyncFilterPreview({
  options,
}: {
  options: TaskSettingsDraft["sync_options"];
}) {
  const { call } = useConsole();
  const [sample, setSample] = useState({
    kind: "file",
    directory: "",
    name: "Movie.mkv",
    size_bytes: "10485760",
  });
  const preview = useRulePreview<FilterResult>(
    call,
    "/api/v1/previews/sync-filter",
    { options, sample },
  );
  const update = (changes: Partial<typeof sample>) =>
    setSample({ ...sample, ...changes });
  const category = preview.result?.category;
  const labels = { VIDEO: "视频", NFO: "NFO", SUBTITLE: "字幕", IMAGE: "图片" };

  return (
    <RulePreview
      title="试跑同步过滤"
      description="用当前未保存的规则草稿即时验证一条样例路径，不扫描网盘、不写状态。"
      busy={preview.busy}
      error={preview.error}
      run={() =>
        void preview.run(() => {
          if (
            sample.kind === "file" &&
            (!/^\d{1,20}$/.test(sample.size_bytes) ||
              BigInt(sample.size_bytes) > 18446744073709551615n)
          )
            throw new Error("样例大小须为 0–18446744073709551615 的整数字节数");
          return {
            sync_options: syncOptionsValues(options),
            sample:
              sample.kind === "directory"
                ? { kind: "directory", path: sample.directory }
                : sample,
          };
        })
      }
    >
      <FieldGrid>
        <Field>
          <span>样例类型</span>
          <Select
            aria-label="样例类型"
            value={sample.kind}
            onChange={(event) => update({ kind: event.target.value })}
          >
            <option value="file">文件</option>
            <option value="directory">目录</option>
          </Select>
        </Field>
        <Field>
          <span>样例目录（相对任务根）</span>
          <Input
            autoComplete="off"
            className="font-mono"
            value={sample.directory}
            maxLength={4096}
            placeholder="Movies/Extras；留空为根目录"
            onChange={(event) => update({ directory: event.target.value })}
          />
        </Field>
        {sample.kind === "file" && (
          <>
            <Field>
              <span>样例文件名</span>
              <Input
                autoComplete="off"
                className="font-mono"
                value={sample.name}
                maxLength={255}
                onChange={(event) => update({ name: event.target.value })}
              />
            </Field>
            <Field>
              <span>样例大小（字节）</span>
              <Input
                inputMode="numeric"
                autoComplete="off"
                className="font-mono"
                value={sample.size_bytes}
                maxLength={20}
                onChange={(event) => update({ size_bytes: event.target.value })}
              />
            </Field>
          </>
        )}
      </FieldGrid>
      {preview.result && (
        <div
          role="status"
          className="flex flex-wrap items-center gap-2 rounded-lg border border-line bg-surface px-3 py-2 text-xs"
        >
          <Badge tone={preview.result.included ? "good" : "warn"} dot>
            {preview.result.included ? "纳入" : "跳过"}
            {category ? ` · ${labels[category]}` : ""}
          </Badge>
          <span className="text-ink wrap-anywhere">{filterReason(preview.result)}</span>
        </div>
      )}
    </RulePreview>
  );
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
    <fieldset className="min-w-0 space-y-2.5 border-0 p-0">
      <legend className="text-xs font-semibold text-ink">{label}删除预算</legend>
      <FieldGrid cols={3}>
        {(
          [
            ["max_count", "数量上限", 4294967295],
            ["min_count", "比例起算数量", value.max_count],
            ["percent", "比例阈值（%）", 100],
          ] as const
        ).map(([key, title, max]) => (
          <Field key={key}>
            <span>{title}</span>
            <Input
              required
              type="number"
              className="font-mono"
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
      <p className="text-[11px] text-muted">
        待删超过 {value.max_count} 个，或超过 {value.min_count} 个且占比 &gt;{" "}
        {value.percent}% 时，整批删除转为人工审批。
      </p>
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
    <div className="space-y-4">
      <SyncFilterFields
        value={value.sync_options}
        onChange={(sync_options) => onChange({ ...value, sync_options })}
      />

      <details
        className="rounded-xl border border-line bg-subtle/25 p-4"
        onInvalidCapture={(e) => {
          e.currentTarget.open = true;
        }}
      >
        <summary className="cursor-pointer text-xs font-semibold text-ink">
          高级安全与删除保护参数
        </summary>
        <div className="mt-4 space-y-4">
          <p className="rounded-lg border border-line bg-surface px-3 py-2 text-xs text-muted">
            说明：当前 115 缺失判定自动清理已关闭（仅新增与更新受管文件），下方连续缺失次数与删除预算将在后续缺失判定验收开放后生效。
          </p>
          <FieldGrid>
            <Field>
              <span>连续缺失扫描次数</span>
              <Input
                required
                name="soft_delete_scans"
                type="number"
                className="font-mono"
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
              <span>文件名单段上限（字节）</span>
              <Input
                required
                name="max_component_bytes"
                type="number"
                className="font-mono"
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

          <Switch
            checked={value.fsync_files}
            onChange={(fsync_files) => onChange({ ...value, fsync_files })}
            label="逐文件写入后同步到磁盘（fsync）"
            description="提高掉电一致性保证，但会增加磁盘写入开销"
          />

          <div className="space-y-4 border-t border-line pt-4">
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
          </div>
        </div>
      </details>
    </div>
  );
}
