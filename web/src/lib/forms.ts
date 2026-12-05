// Numeric inputs keep an editable string (including empty) until submission.
export type NumberDraft<T> = { [K in keyof T]: string };
export function numberDraft<T extends Record<string, number>>(
  values: T,
): NumberDraft<T> {
  return Object.fromEntries(
    Object.entries(values).map(([key, value]) => [key, String(value)]),
  ) as NumberDraft<T>;
}
export function numberValue(value: string): number {
  const number = Number(value);
  if (!value.trim() || !Number.isFinite(number))
    throw new Error("请填写有效的数字");
  return number;
}
export function portValue(value: string): number | null {
  if (value === "") return null;
  const port = numberValue(value);
  if (!Number.isInteger(port) || port < 1 || port > 65535)
    throw new Error("监听端口必须是 1–65535 的整数");
  return port;
}
export function numberValues<T extends Record<string, string>>(
  values: T,
): { [K in keyof T]: number } {
  return Object.fromEntries(
    Object.entries(values).map(([key, value]) => [key, numberValue(value)]),
  ) as { [K in keyof T]: number };
}
