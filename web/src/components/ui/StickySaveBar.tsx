import { Button } from "./Button";

export function StickySaveBar({
  dirty,
  busy = false,
  onReset,
  onSave,
  saveLabel = "保存更改",
  message = "有未保存的更改",
}: {
  dirty: boolean;
  busy?: boolean;
  onReset?: () => void;
  onSave?: () => void;
  saveLabel?: string;
  message?: string;
}) {
  if (!dirty) return null;
  return (
    <div
      role="status"
      className="sticky bottom-[calc(4.5rem+env(safe-area-inset-bottom))] md:bottom-4 z-20 mt-4 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-line-strong bg-surface/95 px-4 py-2.5 shadow-float backdrop-blur-md"
    >
      <div className="flex items-center gap-2 text-xs font-medium text-ink">
        <span className="size-2 rounded-full bg-warn" aria-hidden="true" />
        <span>{message}</span>
      </div>
      <div className="flex items-center gap-2">
        {onReset && (
          <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={onReset}>
            放弃
          </Button>
        )}
        <Button
          type={onSave ? "button" : "submit"}
          size="sm"
          loading={busy}
          onClick={onSave}
        >
          {saveLabel}
        </Button>
      </div>
    </div>
  );
}
