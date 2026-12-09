import type { Call, LibraryRequest } from "./types";
import { requestKey } from "./manual";

const pending = new Map<string, string>();
export async function retryLibraryRequest(call: Call, task: string, original: string) {
  const slot = `vane:library-retry:${task}:${original}`;
  let key = pending.get(slot);
  try { key ??= sessionStorage.getItem(slot) ?? undefined; } catch { /* memory fallback */ }
  key ??= requestKey();
  pending.set(slot, key);
  try { sessionStorage.setItem(slot, key); } catch { /* memory fallback */ }
  const next = await call<LibraryRequest>(`/api/v1/sync-tasks/${task}/library-requests/${original}/retry`, "POST", { key });
  pending.delete(slot);
  try { sessionStorage.removeItem(slot); } catch { /* memory fallback */ }
  return next;
}
