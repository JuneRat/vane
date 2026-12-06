import { Select } from "./components/ui/FormControls";
import { Button } from "./components/ui/Button";
import { Badge, type Tone } from "./components/ui/Badge";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import {
  LayoutDashboard,
  Cloud,
  Server,
  FolderSync,
  Files,
  ShieldCheck,
  History,
  ScrollText,
  Activity,
  LogOut,
  RefreshCw,
  Menu,
  Sun,
  Moon,
  Monitor,
  Settings,
  TriangleAlert,
} from "lucide-react";
import { client, restoreSession, endSession, type BrowserSession, type Overview } from "./api";
import { useRoute, navigate } from "./lib/router";
import { ConsoleContext } from "./lib/console";
import { usePollingQuery } from "./hooks/usePollingQuery";
import { toast, ToastViewport } from "./components/ui/Toast";
import { ConfirmDialog } from "./components/ui/ConfirmDialog";
import { confirmDiscard } from "./hooks/useUnsavedChanges";
import { LoginPage } from "./pages/LoginPage";
import { OverviewPage } from "./pages/OverviewPage";
import { AccountsPage } from "./pages/accounts/AccountsPage";
import { ServersPage } from "./pages/servers/ServersPage";
import { TasksPage } from "./pages/tasks/TasksPage";
import { FilesPage, RunsPage, ApprovalsPage } from "./pages/AuditPages";
import { OperationsPage } from "./pages/OperationsPage";
import { LogsPage } from "./pages/LogsPage";
import { SettingsPage } from "./pages/SettingsPage";
import { PlaybackFailuresPage } from "./pages/PlaybackFailuresPage";
import { date } from "./lib/format";
import "./style.css";
type Theme = "light" | "dark" | "system";
function savedTheme(): Theme {
  try {
    const value = localStorage.getItem("vane_theme");
    return value === "light" || value === "dark" ? value : "system";
  } catch {
    return "system";
  }
}
function applyTheme(theme: Theme) {
  document.documentElement.dataset.theme =
    theme === "system"
      ? matchMedia("(prefers-color-scheme: dark)").matches
        ? "dark"
        : "light"
      : theme;
}
applyTheme(savedTheme());
const navigation = [
  { group: "概览", items: [["overview", "总览", LayoutDashboard]] },
  {
    group: "核心配置",
    items: [
      ["settings", "全局设置", Settings],
      ["accounts", "网盘账号", Cloud],
      ["servers", "媒体服务器", Server],
      ["tasks", "同步任务", FolderSync],
    ],
  },
  {
    group: "数据与审计",
    items: [
      ["files", "托管文件", Files],
      ["approvals", "删除审批", ShieldCheck],
      ["runs", "运行记录", History],
    ],
  },
  { group: "运维工具", items: [["playback", "播放诊断", TriangleAlert], ["logs", "日志", ScrollText], ["operations", "节点与运维", Activity]] },
] as const;
const titles: Record<string, string> = {
  overview: "总览",
  accounts: "网盘账号",
  servers: "媒体服务器",
  tasks: "同步任务",
  files: "托管文件",
  approvals: "删除审批",
  runs: "运行记录",
  operations: "节点与运维",
  logs: "日志",
  settings: "全局设置",
  playback: "播放诊断",
};
function Console({
  session,
  logout,
  expired,
}: {
  session: BrowserSession;
  logout: () => Promise<void>;
  expired: () => void;
}) {
  const route = useRoute(),
    [seconds, setSeconds] = useState(10),
    [theme, setTheme] = useState<Theme>(savedTheme),
    [drawer, setDrawer] = useState(false);
  const [loggingOut, setLoggingOut] = useState(false);
  const logoutPending = useRef(false);
  const [controller] = useState(() => new AbortController());
  const unauthorized = useCallback(() => {
    controller.abort();
    expired();
  }, [controller, expired]);
  const call = useMemo(
    () => client(session, controller.signal, unauthorized),
    [session, controller, unauthorized],
  );
  const query = usePollingQuery<Overview>(call, "/api/v1/overview", seconds);
  useEffect(() => () => controller.abort(), [controller]);
  useEffect(() => {
    applyTheme(theme);
    try {
      localStorage.setItem("vane_theme", theme);
    } catch {
      /* appearance preference may be blocked */
    }
    const media = matchMedia("(prefers-color-scheme: dark)");
    const change = () => applyTheme(theme);
    media.addEventListener("change", change);
    return () => media.removeEventListener("change", change);
  }, [theme]);
  useEffect(() => {
    if (!drawer) return;
    const close = (event: KeyboardEvent) => { if (event.key === "Escape") setDrawer(false); };
    addEventListener("keydown", close);
    return () => removeEventListener("keydown", close);
  }, [drawer]);
  const indicator = (page: string): { value: string; label: string; tone: Tone } | undefined => {
    const c = query.data?.counts;
    if (!c) return;
    const positive = (key: string) => c[key] !== undefined && c[key] !== "0";
    if (page === "accounts") {
      const notices = [
        ["accounts_reauth_required", "需重新授权"],
        ["accounts_expiring_soon", "授权即将到期"],
        ["events_coverage_gap", "事件覆盖缺口"],
      ].filter(([key]) => positive(key)).map(([key, label]) => `${label} ${c[key]}`);
      if (notices.length) return { value: "!", label: notices.join("，"), tone: positive("accounts_reauth_required") ? "danger" : "warn" };
    }
    const counters: Record<string, [string, string, Tone]> = {
      files: ["conflict_files", "冲突文件", "danger"],
      approvals: ["pending_deletes", "待审批删除", "warn"],
      runs: ["active_runs", "活动运行", "info"],
      tasks: ["events_needs_review", "待核对事件", "warn"],
    };
    const counter = counters[page];
    if (counter && positive(counter[0])) return { value: c[counter[0]], label: `${counter[1]} ${c[counter[0]]}`, tone: counter[2] };
  };
  const backLabels: Record<string, string> = { accounts: "返回账号列表", servers: "返回服务器列表", tasks: "返回任务列表" };
  const context = useMemo(
    () => ({
      call,
      signal: controller.signal,
      seconds,
      overview: query.data,
      refresh: query.reload,
    }),
    [call, controller, seconds, query.data, query.reload],
  );
  return (
    <ConsoleContext.Provider value={context}>
      <ConfirmDialog />
      <div className="min-h-screen md:grid md:grid-cols-[210px_minmax(0,1fr)] lg:grid-cols-[238px_minmax(0,1fr)]">
        <div className="sticky top-0 z-20 flex h-16 items-center justify-between border-b border-line bg-sidebar px-5 md:hidden">
          <div className="flex items-center gap-2.5 text-[21px] font-bold tracking-[-1px]">
            <i className="flex size-[34px] items-center justify-center rounded-[10px] bg-brand text-[23px] text-white not-italic">
              V
            </i>
            Vane
          </div>
          <Button
            variant="ghost"
            aria-label="打开导航"
            aria-expanded={drawer}
            aria-controls="console-navigation"
            onClick={() => setDrawer(!drawer)}
          >
            <Menu size={22} />
          </Button>
        </div>
        {drawer && <button aria-label="关闭导航" className="fixed inset-x-0 top-16 bottom-0 z-20 bg-ink/30 md:hidden" onClick={() => setDrawer(false)} />}
        <aside
          id="console-navigation"
          className={
            "fixed top-16 bottom-0 left-0 z-30 w-[min(320px,calc(100%-32px))] flex-col overflow-y-auto border-r border-line bg-sidebar p-[18px] shadow-panel md:sticky md:top-0 md:bottom-auto md:z-auto md:h-screen md:w-auto md:py-7 md:shadow-none " +
            (drawer ? "flex" : "hidden md:flex")
          }
        >
          <div className="mb-8 hidden items-center gap-2.5 text-2xl font-bold tracking-[-1px] md:flex">
            <i className="flex size-[34px] items-center justify-center rounded-[10px] bg-brand text-[23px] text-white not-italic">
              V
            </i>
            Vane{" "}
            <small className="ml-auto block text-[10px] tracking-[1px] text-muted">
              控制台
            </small>
          </div>
          <nav aria-label="主导航">
            {navigation.map((group) => (
              <div className="mb-2.5 md:mb-[22px]" key={group.group}>
                <small className="mx-3 mb-2 block text-[10px] tracking-[2px] text-muted">
                  {group.group}
                </small>
                {group.items.map(([path, label, Icon]) => {
                  const badge = indicator(path);
                  return (
                  <button
                    className="mb-1 flex w-full cursor-pointer items-center justify-start gap-2 rounded-[7px] px-3 py-2.5 text-sm font-medium text-muted aria-[current=page]:bg-accent-soft aria-[current=page]:font-semibold aria-[current=page]:text-accent hover:bg-accent-soft focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent"
                    key={path}
                    aria-current={route.page === path ? "page" : undefined}
                    onClick={() => {
                      navigate(path);
                      setDrawer(false);
                    }}
                  >
                    <Icon size={18} />
                    <span>{label}</span>
                    {badge && <span className="ml-auto" title={badge.label} aria-label={badge.label}><Badge tone={badge.tone}>{badge.value}</Badge></span>}
                  </button>
                ); })}
              </div>
            ))}
          </nav>
          <div className="mt-3 flex flex-col gap-3 border-t border-line pt-[18px] md:mt-auto">
            <label className="flex flex-row items-center gap-2 self-start text-sm font-medium text-muted">
              外观
              <Select
                className="flex-1"
                aria-label="外观"
                value={theme}
                onChange={(e) => setTheme(e.target.value as Theme)}
              >
                <option value="system">跟随系统</option>
                <option value="light">浅色</option>
                <option value="dark">深色</option>
              </Select>
              {theme === "dark" ? (
                <Moon size={16} />
              ) : theme === "light" ? (
                <Sun size={16} />
              ) : (
                <Monitor size={16} />
              )}
            </label>
            <Button variant="ghost" loading={loggingOut} onClick={async () => {
              if (logoutPending.current) return;
              logoutPending.current = true;
              try {
                if (!await confirmDiscard()) return;
                setLoggingOut(true);
                await logout();
              } catch (error) {
                toast("退出未完成，当前会话仍保留，请重试：" + String(error), true);
              } finally {
                logoutPending.current = false;
                setLoggingOut(false);
              }
            }}>
              <LogOut size={16} />
              退出控制面
            </Button>
            <small className="block wrap-anywhere px-2.5 text-xs text-muted">
              会话最晚到期 {date(session.expires_at)}
            </small>
            <small className="block font-normal wrap-anywhere text-xs text-muted pl-2.5">
              Vane · {query.data?.health.version || "—"}
            </small>
          </div>
        </aside>
        <main className="mx-auto w-full min-w-0 max-w-[1600px] px-4 py-4 md:px-6 md:py-5 lg:px-10 lg:py-6">
          <header className="mb-4 flex flex-wrap items-center justify-between gap-3">
            <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1">
              <h1 className="text-2xl font-bold tracking-[-0.7px]">{titles[route.page] || "总览"}</h1>
              {route.id && backLabels[route.page] && <a className="text-xs text-accent hover:underline focus-visible:outline-2 focus-visible:outline-accent" href={`#/${route.page}`}>{backLabels[route.page]}</a>}
            </div>
            <div className="flex w-full flex-wrap items-center gap-2 text-xs md:w-auto">
              <label className="flex shrink-0 items-center gap-2 whitespace-nowrap text-muted">
                <span>自动刷新</span>
                <span className="w-[100px]">
                <Select aria-label="自动刷新" value={seconds} onChange={(e) => setSeconds(Number(e.target.value))}>
                  <option value={0}>关闭</option>
                  <option value={10}>每 10 秒</option>
                  <option value={30}>每 30 秒</option>
                  <option value={60}>每 60 秒</option>
                </Select>
                </span>
              </label>
              <Button variant="secondary" aria-label="刷新" onClick={() => dispatchEvent(new Event("vane:refresh"))}>
                <RefreshCw size={16} /><span className="sr-only md:not-sr-only">刷新</span>
              </Button>
              {query.at && <time className="ml-auto text-[11px] text-muted md:ml-1" dateTime={query.at} title={`上次更新：${date(query.at)}`}>
                上次更新 {new Date(query.at).toLocaleTimeString("zh-CN", { hour12: false })}
              </time>}
            </div>
          </header>
          {query.error && (
            <p
              className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
              role="alert"
            >
              数据可能过期，保留上次快照：{query.error}
            </p>
          )}
          <div
            className="flex min-w-0 flex-col gap-4 md:gap-5"
            key={route.page === "operations" ? "operations" : route.page + ":" + (route.id || "")}
          >
            {route.page === "accounts" ? (
              <AccountsPage />
            ) : route.page === "servers" ? (
              <ServersPage />
            ) : route.page === "tasks" ? (
              <TasksPage />
            ) : route.page === "files" ? (
              <FilesPage key={route.key} />
            ) : route.page === "approvals" ? (
              <ApprovalsPage />
            ) : route.page === "runs" ? (
              <RunsPage key={route.key} />
            ) : route.page === "operations" ? (
              <OperationsPage />
            ) : route.page === "logs" ? (
              <LogsPage key={route.key} />
            ) : route.page === "playback" ? (
              <PlaybackFailuresPage key={route.key} />
            ) : route.page === "settings" ? (
              <SettingsPage />
            ) : (
              <OverviewPage />
            )}
          </div>
        </main>
      </div>
    </ConsoleContext.Provider>
  );
}
function App() {
  type Auth = { status: "restoring" } | { status: "failed"; message: string }
    | { status: "anonymous"; message: string } | { status: "authenticated"; session: BrowserSession };
  const [auth, setAuth] = useState<Auth>({ status: "restoring" });
  const [retry, setRetry] = useState(0);
  const channel = useRef<BroadcastChannel | null>(null);
  const expired = useCallback(() => {
    setAuth({ status: "anonymous", message: "浏览器会话已到期、被撤销或管理员令牌已轮换，请重新登录" });
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    setAuth({ status: "restoring" });
    restoreSession(AbortSignal.any([controller.signal, AbortSignal.timeout(10000)]))
      .then((session) => {
        if (!controller.signal.aborted) setAuth(session
          ? { status: "authenticated", session }
          : { status: "anonymous", message: "" });
      }).catch((error) => {
        if (!controller.signal.aborted) setAuth({ status: "failed", message: String(error) });
      });
    return () => controller.abort();
  }, [retry]);
  useEffect(() => {
    if (typeof BroadcastChannel === "undefined") return;
    const current = new BroadcastChannel("vane-admin-session");
    channel.current = current;
    current.onmessage = (event) => {
      if (event.data === "revoked") setAuth({ status: "anonymous", message: "此浏览器会话已在其他页面退出，请重新登录" });
      if (event.data === "replaced") setRetry((value) => value + 1);
    };
    return () => { channel.current = null; current.close(); };
  }, []);
  const logout = useCallback(async () => {
    if (auth.status !== "authenticated") return;
    const session = auth.session;
    await endSession(session);
    setAuth((current) => current.status === "authenticated" && current.session === session
      ? { status: "anonymous", message: "已退出，浏览器会话已撤销" } : current);
    channel.current?.postMessage("revoked");
  }, [auth]);
  return (
    <>
      {auth.status === "authenticated" ? <Console session={auth.session} logout={logout} expired={expired} />
        : auth.status === "anonymous" ? <LoginPage message={auth.message} onLogin={(session) => {
          setAuth({ status: "authenticated", session });
          channel.current?.postMessage("replaced");
        }} />
        : <main className="grid min-h-screen place-items-center p-6">
          <div className="w-full max-w-[440px] rounded-[20px] border border-line bg-surface p-7 shadow-panel">
            <h1 className="text-2xl font-bold">{auth.status === "restoring" ? "正在恢复浏览器会话" : "暂时无法恢复会话"}</h1>
            {auth.status === "restoring" ? <p role="status" className="mt-4 text-muted">正在连接控制面…</p>
              : <><p role="alert" className="my-4 wrap-anywhere text-warn">{auth.message}</p>
                <div className="flex gap-3"><Button onClick={() => setRetry((value) => value + 1)}>重试恢复</Button>
                  <Button variant="secondary" onClick={() => setAuth({ status: "anonymous", message: "" })}>重新登录</Button></div></>}
          </div>
        </main>}
      <ToastViewport />
    </>
  );
}
createRoot(document.getElementById("root")!).render(<App />);
