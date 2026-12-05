import { Select, Input, Field } from "../ui/FormControls";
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
  const preset = customValue === value
    ? "custom"
    : (presets.find(([, cron]) => cron === value)?.[1] ?? "custom");
  return (
    <div className="min-w-0">
      <Field>
        {label} · 常用计划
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
          <option value="custom">自定义表达式</option>
        </Select>
      </Field>
      <Field>
        {label} Cron · UTC
        <Input
          name={name}
          value={value}
          maxLength={64}
          required={required}
          onChange={(e) => {
            setCustomValue(null);
            setValue(e.target.value);
          }}
          placeholder="0 0 18 * * *"
        />
      </Field>
      <small className="block font-normal wrap-anywhere text-xs text-muted">
        使用 UTC；北京时间减 8 小时。支持 5 段表达式，或首位为秒的 6 / 7
        段表达式。
      </small>
    </div>
  );
}
