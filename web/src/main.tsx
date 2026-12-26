import { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { restoreSession, endSession, type BrowserSession } from "./api";
import { formatError } from "./lib/format";
import { Button } from "./components/ui/Button";
import { ToastViewport } from "./components/ui/Toast";
import { LoginPage } from "./pages/LoginPage";
import { AppShell } from "./AppShell";
import "./style.css";

function App() {
  type Auth =
    | { status: "restoring" }
    | { status: "failed"; message: string }
    | { status: "anonymous"; message: string }
    | { status: "authenticated"; session: BrowserSession };
  const [auth, setAuth] = useState<Auth>({ status: "restoring" });
  const [retry, setRetry] = useState(0);
  const channel = useRef<BroadcastChannel | null>(null);

  const expired = useCallback(() => {
    setAuth({
      status: "anonymous",
      message: "浏览器会话已到期、被撤销或管理员令牌已轮换，请重新登录",
    });
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    setAuth({ status: "restoring" });
    restoreSession(
      AbortSignal.any([controller.signal, AbortSignal.timeout(10000)]),
    )
      .then((session) => {
        if (!controller.signal.aborted)
          setAuth(
            session
              ? { status: "authenticated", session }
              : { status: "anonymous", message: "" },
          );
      })
      .catch((error) => {
        if (!controller.signal.aborted)
          setAuth({ status: "failed", message: formatError(error) });
      });
    return () => controller.abort();
  }, [retry]);

  useEffect(() => {
    if (typeof BroadcastChannel === "undefined") return;
    const current = new BroadcastChannel("vane-admin-session");
    channel.current = current;
    current.onmessage = (event) => {
      if (event.data === "revoked")
        setAuth({
          status: "anonymous",
          message: "此浏览器会话已在其他页面退出，请重新登录",
        });
      if (event.data === "replaced") setRetry((value) => value + 1);
    };
    return () => {
      channel.current = null;
      current.close();
    };
  }, []);

  const logout = useCallback(async () => {
    if (auth.status !== "authenticated") return;
    const session = auth.session;
    await endSession(session);
    setAuth((current) =>
      current.status === "authenticated" && current.session === session
        ? { status: "anonymous", message: "已退出，浏览器会话已撤销" }
        : current,
    );
    channel.current?.postMessage("revoked");
  }, [auth]);

  return (
    <>
      {auth.status === "authenticated" ? (
        <AppShell
          session={auth.session}
          updateSession={(session) => setAuth({ status: "authenticated", session })}
          logout={logout}
          expired={expired}
        />
      ) : auth.status === "anonymous" ? (
        <LoginPage
          message={auth.message}
          onLogin={(session) => {
            setAuth({ status: "authenticated", session });
            channel.current?.postMessage("replaced");
          }}
        />
      ) : (
        <main className="grid min-h-screen place-items-center bg-canvas p-6">
          <div className="w-full max-w-[400px] rounded-2xl border border-line bg-surface p-6 shadow-panel">
            <h1 className="text-lg font-semibold text-ink">
              {auth.status === "restoring"
                ? "正在恢复浏览器会话"
                : "暂时无法恢复会话"}
            </h1>
            {auth.status === "restoring" ? (
              <p role="status" className="mt-2 text-xs text-muted">
                正在连接控制面…
              </p>
            ) : (
              <>
                <p role="alert" className="my-3 text-xs text-danger wrap-anywhere">
                  {auth.message}
                </p>
                <div className="flex gap-2">
                  <Button onClick={() => setRetry((value) => value + 1)}>
                    重试恢复
                  </Button>
                  <Button
                    variant="secondary"
                    onClick={() => setAuth({ status: "anonymous", message: "" })}
                  >
                    重新登录
                  </Button>
                </div>
              </>
            )}
          </div>
        </main>
      )}
      <ToastViewport />
    </>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
