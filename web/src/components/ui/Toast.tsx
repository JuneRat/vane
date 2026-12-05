import { Button } from "./Button";
import { useEffect, useState } from "react";
type Message = { id: number; text: string; error: boolean };
const listeners = new Set<(m: Message) => void>();
let serial = 0;
export function toast(text: string, error = false) {
  listeners.forEach((fn) => fn({ id: ++serial, text, error }));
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
        message.error ? 12000 : 6000,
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
    <div className="pointer-events-none fixed right-4 bottom-4 z-100 flex w-[min(420px,calc(100vw-32px))] flex-col gap-2.5 md:right-6 md:bottom-6">
      {items.map((m) => (
        <div
          className={
            "pointer-events-auto flex items-center gap-3 rounded-[10px] border border-current bg-surface px-4 py-3 text-sm shadow-panel " +
            `${m.error ? "text-danger" : "text-good"}`
          }
          key={m.id}
          role={m.error ? "alert" : "status"}
        >
          <span className="flex-1 wrap-anywhere">{m.text}</span>
          <Button
            variant="ghost"
            className="pointer-events-auto"
            aria-label="关闭提示"
            onClick={() => setItems((v) => v.filter((x) => x.id !== m.id))}
          >
            ×
          </Button>
        </div>
      ))}
    </div>
  );
}
