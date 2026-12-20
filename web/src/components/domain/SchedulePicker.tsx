import { Select, Input, Field, HelpTip } from "../ui/FormControls";
import { useMemo, useState } from "react";

// Presets are UTC expressions accepted by the same backend cron parser as custom input.
const presets = [
  ["不定时运行", ""],
  ["每 15 分钟", "0 */15 * * * *"],
  ["每小时", "0 0 * * * *"],
  ["每天北京时间 02:00", "0 0 18 * * *"],
  ["每周日北京时间 02:00", "0 0 18 * * SAT"],
] as const;

const monthNames: Record<string, number> = {
  JAN: 1, FEB: 2, MAR: 3, APR: 4, MAY: 5, JUN: 6,
  JUL: 7, AUG: 8, SEP: 9, OCT: 10, NOV: 11, DEC: 12,
};
const dowNames: Record<string, number> = {
  SUN: 0, MON: 1, TUE: 2, WED: 3, THU: 4, FRI: 5, SAT: 6,
};

function parseCronField(
  raw: string,
  min: number,
  max: number,
  names?: Record<string, number>,
  isDow = false,
): Set<number> | null {
  const out = new Set<number>();
  const parseToken = (tok: string): number | null => {
    const up = tok.toUpperCase();
    if (names && Object.hasOwn(names, up)) return names[up];
    if (!/^\d+$/.test(tok)) return null;
    const n = Number(tok);
    if (isDow && n === 7) return 0;
    return n >= min && n <= max ? n : null;
  };
  for (const part of raw.split(",")) {
    const [rangePart, stepPart] = part.split("/");
    if (part.split("/").length > 2) return null;
    const step = stepPart === undefined ? 1 : /^\d+$/.test(stepPart) ? Number(stepPart) : 0;
    if (step < 1) return null;
    if (rangePart === "*" || rangePart === "?") {
      for (let v = min; v <= max; v += step) out.add(isDow && v === 7 ? 0 : v);
    } else if (rangePart.includes("-")) {
      const bounds = rangePart.split("-");
      if (bounds.length !== 2) return null;
      const start = parseToken(bounds[0]);
      const end = parseToken(bounds[1]);
      if (start === null || end === null || start > end) return null;
      for (let v = start; v <= end; v += step) out.add(isDow && v === 7 ? 0 : v);
    } else {
      const v = parseToken(rangePart);
      if (v === null) return null;
      if (stepPart !== undefined) {
        for (let cur = v; cur <= max; cur += step) out.add(isDow && cur === 7 ? 0 : cur);
      } else {
        out.add(v);
      }
    }
  }
  return out.size ? out : null;
}

function nextUtcRuns(expr: string, count = 2): Date[] | null {
  const parts = expr.trim().split(/\s+/).filter(Boolean);
  if (parts.length < 5 || parts.length > 7) return null;
  const hasSec = parts.length >= 6;
  const offset = hasSec ? 1 : 0;
  const secs = hasSec ? parseCronField(parts[0], 0, 59) : new Set([0]);
  const mins = parseCronField(parts[offset], 0, 59);
  const hours = parseCronField(parts[offset + 1], 0, 23);
  const doms = parseCronField(parts[offset + 2], 1, 31);
  const mons = parseCronField(parts[offset + 3], 1, 12, monthNames);
  const dows = parseCronField(parts[offset + 4], 0, 7, dowNames, true);
  if (!secs || !mins || !hours || !doms || !mons || !dows) return null;
  const domAny = parts[offset + 2] === "*" || parts[offset + 2] === "?";
  const dowAny = parts[offset + 4] === "*" || parts[offset + 4] === "?";

  const results: Date[] = [];
  const start = new Date();
  start.setUTCMilliseconds(0);
  start.setUTCSeconds(start.getUTCSeconds() + 1);
  const cursor = new Date(start.getTime());
  const limit = start.getTime() + 366 * 86400 * 1000;
  const firstSec = Math.min(...secs);

  for (let guard = 0; guard < 50000 && cursor.getTime() <= limit && results.length < count; guard++) {
    const mon = cursor.getUTCMonth() + 1;
    if (!mons.has(mon)) {
      cursor.setUTCMonth(cursor.getUTCMonth() + 1, 1);
      cursor.setUTCHours(0, 0, firstSec, 0);
      continue;
    }
    const domMatch = doms.has(cursor.getUTCDate());
    const dowMatch = dows.has(cursor.getUTCDay());
    const dayOk = domAny && dowAny ? true : domAny ? dowMatch : dowAny ? domMatch : domMatch || dowMatch;
    if (!dayOk) {
      cursor.setUTCDate(cursor.getUTCDate() + 1);
      cursor.setUTCHours(0, 0, firstSec, 0);
      continue;
    }
    if (!hours.has(cursor.getUTCHours())) {
      cursor.setUTCHours(cursor.getUTCHours() + 1, 0, firstSec, 0);
      continue;
    }
    if (!mins.has(cursor.getUTCMinutes())) {
      cursor.setUTCMinutes(cursor.getUTCMinutes() + 1, firstSec, 0);
      continue;
    }
    const nextSec = [...secs].sort((a, b) => a - b).find((s) => s >= cursor.getUTCSeconds());
    if (nextSec === undefined) {
      cursor.setUTCMinutes(cursor.getUTCMinutes() + 1, firstSec, 0);
      continue;
    }
    cursor.setUTCSeconds(nextSec, 0);
    results.push(new Date(cursor.getTime()));
    cursor.setUTCSeconds(cursor.getUTCSeconds() + 1);
  }
  return results.length ? results : null;
}

function formatLocalTime(d: Date) {
  return d.toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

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
  const preview = useMemo(() => (value.trim() ? nextUtcRuns(value) : null), [value]);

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
      {value.trim() && (
        <p className="text-[11px] text-muted">
          {preview
            ? `本地时间预计运行：${preview.map(formatLocalTime).join("、")}`
            : "未能本地预览此表达式，保存时将由服务端校验。"}
        </p>
      )}
    </div>
  );
}
