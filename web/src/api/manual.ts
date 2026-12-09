import type { Call, LibraryRequest } from "./types";

type Scan = { mode: "FULL" | "INCREMENTAL"; directory?: string; force?: boolean };
const pending = new Map<string, string>();

export function requestKey() {
  // LAN HTTP consoles also need stable keys; randomUUID requires HTTPS.
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

// A lost response can be retried, including after reloading this browser tab.
// Only successful acknowledgement releases the key for a new explicit scan.
export async function submitManual(call: Call, task: string, scan: Scan) {
  const slot = `vane:manual:${task}:${JSON.stringify(scan)}`;
  let key = pending.get(slot);
  try { key ??= sessionStorage.getItem(slot) ?? undefined; } catch { /* memory fallback */ }
  key ??= requestKey();
  pending.set(slot, key);
  try { sessionStorage.setItem(slot, key); } catch { /* memory fallback */ }
  const result = await call<LibraryRequest>(`/api/v1/sync-tasks/${task}/run`, "POST", {
    ...scan, idempotency_key: key,
  });
  pending.delete(slot);
  try { sessionStorage.removeItem(slot); } catch { /* memory fallback */ }
  return result;
}
