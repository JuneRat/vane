import { Select, Input, Field, HelpTip } from "../ui/FormControls";
import { useState } from "react";

// Presets are UTC expressions accepted by the same backend cron parser as custom input.
const presets = [
  ["不定时运行", ""],
  ["每 15 分钟", "0 */15 * * * *"],
  ["每小时", "0 0 * * * *"],
  ["每天北京时间 02:00", "0 0 18 * * *"],
  ["每周日北京时间 02:00", "0 0 18 * * SAT"],
] as const;

export function Schedule({
  name,
  label,
  initial,
  value: controlled,
  onChange,
  required = false,
}: {
  name: string;
  label: string;
  initial?: string | null;
  value?: string;
  onChange?: (value: string) => void;
  required?: boolean;
}) {
  const [local, setLocal] = useState(initial || "");
  const value = controlled ?? local;
  const setValue = (next: string) => {
    setLocal(next);
    onChange?.(next);
  };
  const [customValue, setCustomValue] = useState<string | null>(null);
  if (customValue !== null && customValue !== value) setCustomValue(null);
  const preset =
    customValue === value
      ? "custom"
      : (presets.find(([, cron]) => cron === value)?.[1] ?? "custom");
  return (
    <div className="min-w-0 space-y-3">
      <Field>
        <span>{label}计划</span>
        <Select
          aria-label={label + " · 常用计划"}
          value={preset}
          onChange={(e) => {
            setCustomValue(e.target.value === "custom" ? value : null);
            if (e.target.value !== "custom") setValue(e.target.value);
          }}
        >
          {presets
            .filter(([, cron]) => !required || cron)
            .map(([text, cron]) => (
              <option key={cron} value={cron}>
                {text}
              </option>
            ))}
          <option value="custom">自定义 Cron 表达式</option>
        </Select>
      </Field>
      <Field>
        <span className="inline-flex items-center gap-1.5">
          {label} Cron（UTC）
          <HelpTip text="按 UTC 计算（北京时间减 8 小时）。支持 5 段标准 Cron，或首位为秒的 6/7 段表达式。" />
        </span>
        <Input
          name={name}
          value={value}
          maxLength={64}
          required={required}
          className="font-mono"
          onChange={(e) => {
            setCustomValue(null);
            setValue(e.target.value);
          }}
          placeholder="0 0 18 * * *"
        />
      </Field>
    </div>
  );
}
