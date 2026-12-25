import { Button } from "./Button";
import { useEffect, useId, useRef, type ReactNode } from "react";
import { X } from "lucide-react";

const widths = {
  md: "w-[min(520px,100vw)]",
  lg: "w-[min(680px,100vw)]",
} as const;

export function Drawer({
  title,
  description,
  size = "md",
  headerExtra,
  onClose,
  children,
}: {
  title: ReactNode;
  description?: ReactNode;
  size?: keyof typeof widths;
  headerExtra?: ReactNode;
  onClose: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null),
    id = useId();
  useEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);
  return (
    <dialog
      ref={ref}
      aria-labelledby={id}
      aria-describedby={description ? id + "-description" : undefined}
      className={`vane-drawer-anim m-0 ml-auto h-dvh max-h-none border-l border-line bg-surface p-0 text-ink shadow-float ${widths[size]}`}
      onCancel={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }}
      onClick={(e) => {
        if (e.target === ref.current) onClose();
      }}
    >
      <div className="flex h-full flex-col">
        <div className="flex items-start justify-between gap-3 border-b border-line px-4 py-3 md:px-5 md:py-4">
          <div className="min-w-0 flex-1">
            <h2 id={id} className="truncate text-[15px] font-semibold tracking-[-0.01em] text-ink">
              {title}
            </h2>
            {description && (
              <p id={id + "-description"} className="mt-0.5 text-xs wrap-anywhere text-muted">{description}</p>
            )}
          </div>
          {headerExtra}
          <Button variant="ghost" size="icon" aria-label="关闭" onClick={onClose}>
            <X size={16} />
          </Button>
        </div>
        <div className="min-w-0 flex-1 overflow-y-auto overscroll-contain px-4 pt-4 pb-[max(1rem,env(safe-area-inset-bottom))] md:px-5">{children}</div>
      </div>
    </dialog>
  );
}
