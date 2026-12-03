import { Button } from "./Button";
import { useEffect, useId, useRef, type ReactNode } from "react";
import { X } from "lucide-react";
export function Modal({
  title,
  onClose,
  children,
}: {
  title: string;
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
      className="m-auto max-h-[90vh] w-[min(560px,calc(100vw-32px))] rounded-[14px] border border-line bg-surface p-5 text-ink shadow-[0_24px_80px_#0004] backdrop:bg-[#0a182a77] backdrop:backdrop-blur-[3px] md:p-[26px]"
      ref={ref}
      aria-labelledby={id}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
    >
      <div className="mb-[18px] flex flex-wrap items-start justify-between gap-4 md:flex-nowrap md:items-center">
        <h2 className="text-lg font-semibold" id={id}>
          {title}
        </h2>
        <Button variant="ghost" aria-label="关闭" onClick={onClose}>
          <X size={18} />
        </Button>
      </div>
      {children}
    </dialog>
  );
}
