// A due QR request waits for the tab to return. Never replay an in-flight exchange.
export function visibleTimeout(run: () => void, delay: number) {
  const ready = () => {
    if (document.visibilityState !== "visible") {
      document.addEventListener("visibilitychange", ready);
      return;
    }
    document.removeEventListener("visibilitychange", ready);
    run();
  };
  const timer = window.setTimeout(ready, delay);
  return () => {
    window.clearTimeout(timer);
    document.removeEventListener("visibilitychange", ready);
  };
}
