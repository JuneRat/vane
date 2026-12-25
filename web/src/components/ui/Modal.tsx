import { Button } from "./Button";
import { useEffect, useId, useRef, type ReactNode } from "react";
import { X } from "lucide-react";

const widths = {
  sm: "w-[min(440px,calc(100vw-32px))]",
  md: "w-[min(580px,calc(100vw-32px))]",
  lg: "w-[min(760px,calc(100vw-32px))]",
} as const;

export function Modal({
  title,
  description,
  size = "md",
  onClose,
  children,
}: {
  title: string;
  description?: string;
  size?: keyof typeof widths;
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
      className={`vane-modal-anim m-auto max-h-[88dvh] overflow-hidden rounded-2xl border border-line bg-surface p-0 text-ink shadow-float ${widths[size]}`}
      ref={ref}
      aria-labelledby={id}
      aria-describedby={description ? id + "-description" : undefined}
      onCancel={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }}
      onClick={(e) => {
        if (e.target === ref.current) onClose();
      }}
    >
      <div className="flex max-h-[88dvh] flex-col">
        <div className="flex items-start justify-between gap-4 border-b border-line px-4 py-3 md:px-5 md:py-4">
          <div className="min-w-0">
            <h2 className="text-[15px] font-semibold tracking-[-0.01em] text-ink" id={id}>
              {title}
            </h2>
            {description && (
              <p id={id + "-description"} className="mt-0.5 text-xs text-muted">{description}</p>
            )}
          </div>
          <Button variant="ghost" size="icon" aria-label="关闭" onClick={onClose}>
            <X size={16} />
          </Button>
        </div>
        <div className="overflow-y-auto overscroll-contain px-4 pt-4 pb-[max(1rem,env(safe-area-inset-bottom))] md:px-5">{children}</div>
      </div>
    </dialog>
  );
}
