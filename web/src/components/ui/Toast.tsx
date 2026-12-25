import { Button } from "./Button";
import { useEffect, useState } from "react";
import { CircleAlert, CircleCheck, X } from "lucide-react";

type Message = { id: number; text: string; error: boolean; link?: {href:string; label:string} };
const listeners = new Set<(m: Message) => void>();
let serial = 0;

export function toast(text: string, error = false, link?: Message["link"]) {
  listeners.forEach((fn) => fn({ id: ++serial, text, error, link }));
}

export function ToastViewport() {
  const [items, setItems] = useState<Message[]>([]);
  useEffect(() => {
    const timers = new Set<ReturnType<typeof setTimeout>>();
    const receive = (message: Message) => {
      setItems((v) => [...v.slice(-3), message]);
      const t = setTimeout(
        () => {
          setItems((v) => v.filter((m) => m.id !== message.id));
          timers.delete(t);
        },
        message.error || message.link ? 12000 : 5000,
      );
      timers.add(t);
    };
    listeners.add(receive);
    return () => {
      listeners.delete(receive);
      timers.forEach(clearTimeout);
    };
  }, []);
  return (
    <div className="pointer-events-none fixed right-4 top-16 z-100 md:top-auto flex w-[min(400px,calc(100vw-32px))] flex-col gap-2 max-md:max-h-[40dvh] max-md:overflow-y-auto md:right-6 md:bottom-6">
      {items.map((m) => (
        <div
          className={`pointer-events-auto flex items-start gap-2.5 rounded-xl border bg-surface px-3.5 py-3 text-[13px] shadow-float ${
            m.error ? "border-danger-line" : "border-line"
          }`}
          key={m.id}
          role={m.error ? "alert" : "status"}
        >
          {m.error ? (
            <CircleAlert size={16} className="mt-0.5 shrink-0 text-danger" />
          ) : (
            <CircleCheck size={16} className="mt-0.5 shrink-0 text-good" />
          )}
          <span className="min-w-0 flex-1 leading-snug text-ink wrap-anywhere">
            {m.text}
            {m.link && <a className="pointer-events-auto mt-1 block text-accent underline" href={m.link.href}
              onClick={() => setItems(items => items.filter(x => x.id !== m.id))}>{m.link.label}</a>}
          </span>
          <Button
            variant="ghost"
            size="icon"
            className="pointer-events-auto -my-1 -mr-1 size-9 md:size-6"
            aria-label="关闭提示"
            onClick={() => setItems((v) => v.filter((x) => x.id !== m.id))}
          >
            <X size={14} />
          </Button>
        </div>
      ))}
    </div>
  );
}
