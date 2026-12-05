import { useEffect, useRef, type RefObject } from "react";
import { confirmAction } from "../components/ui/ConfirmDialog";

const drafts = new Set<RefObject<boolean>>();
let confirming = false;

export function hasUnsavedChanges() {
  return [...drafts].some((draft) => draft.current);
}

export async function confirmDiscard() {
  if (confirming) return false;
  if (!hasUnsavedChanges()) return true;
  confirming = true;
  try {
    return await confirmAction("有未保存的修改，离开将丢弃这些修改。确认离开？");
  } finally {
    confirming = false;
  }
}

export function useUnsavedChanges(dirty: boolean) {
  const current = useRef(dirty);
  current.current = dirty;
  useEffect(() => {
    drafts.add(current);
    return () => { drafts.delete(current); };
  }, []);
  return current;
}
