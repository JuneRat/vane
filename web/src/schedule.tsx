import { useState } from "react";

// Presets are UTC expressions accepted by the same backend cron parser as custom input.
const presets = [
  ["不定时运行", ""],
  ["每 15 分钟", "0 */15 * * * *"],
  ["每小时", "0 0 * * * *"],
  ["每天北京时间 02:00", "0 0 18 * * *"],
  ["每周日北京时间 02:00", "0 0 18 * * SAT"],
] as const;

export function Schedule({ name, label, initial, required = false }: {
  name: string; label: string; initial?: string | null; required?: boolean;
}) {
  const [value, setValue] = useState(initial || "");
  const [custom, setCustom] = useState(false);
  const preset = custom ? "custom" : presets.find(([, cron]) => cron === value)?.[1] ?? "custom";
  return <div className="schedule">
    <label>{label} · 常用计划
      <select aria-label={label + " · 常用计划"} value={preset} onChange={(e) => {
        setCustom(e.target.value === "custom");
        if (e.target.value !== "custom") setValue(e.target.value);
      }}>
        {presets.filter(([, cron]) => !required || cron).map(([text, cron]) =>
          <option key={cron} value={cron}>{text}</option>)}
        <option value="custom">自定义表达式</option>
      </select>
    </label>
    <label>{label} Cron · UTC
      <input name={name} value={value} maxLength={64} required={required}
        onChange={(e) => { setCustom(true); setValue(e.target.value); }} placeholder="0 0 18 * * *" />
    </label>
    <small>使用 UTC；北京时间减 8 小时。支持 5 段表达式，或首位为秒的 6 / 7 段表达式。</small>
  </div>;
}
