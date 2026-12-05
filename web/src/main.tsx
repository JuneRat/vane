import { Select } from "./components/ui/FormControls";
import { Button } from "./components/ui/Button";
import { useCallback, useEffect, useMemo, useState } from "react";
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
import { client, type Overview } from "./api";
import { useRoute, navigate } from "./lib/router";
import { ConsoleContext } from "./lib/console";
import { usePollingQuery } from "./hooks/usePollingQuery";
import { ToastViewport } from "./components/ui/Toast";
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
      ["accounts", "网盘账号", Cloud],
      ["servers", "媒体服务器", Server],
      ["tasks", "同步任务", FolderSync],
      ["settings", "全局设置", Settings],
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
  token,
  logout,
}: {
  token: string;
  logout: (expired?: boolean) => void;
}) {
  const route = useRoute(),
    [seconds, setSeconds] = useState(10),
    [theme, setTheme] = useState<Theme>(savedTheme),
    [drawer, setDrawer] = useState(false);
  const [controller] = useState(() => new AbortController());
  const unauthorized = useCallback(() => {
    controller.abort();
    logout(true);
  }, [controller, logout]);
  const call = useMemo(
    () => client(token, controller.signal, unauthorized),
    [token, controller, unauthorized],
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
  const count = (page: string) => {
    const c = query.data?.counts;
    if (!c) return "";
    if (page === "accounts")
      return c.accounts_reauth_required !== "0" ||
        c.accounts_expiring_soon !== "0"
        ? "!"
        : "";
    return (
      (
        {
          files: c.conflict_files,
          approvals: c.pending_deletes,
          runs: c.active_runs,
        } as Record<string, string>
      )[page] || ""
    );
  };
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
        <div className="flex items-center justify-between border-b border-line bg-sidebar px-5 py-3.5 md:hidden">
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
            onClick={() => setDrawer(!drawer)}
          >
            <Menu size={22} />
          </Button>
        </div>
        <aside
          className={
            "static h-auto flex-col overflow-y-auto border-r border-line bg-sidebar p-[18px] md:sticky md:top-0 md:h-screen md:py-7 " +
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
                {group.items.map(([path, label, Icon]) => (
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
                    {count(path) && count(path) !== "0" && (
                      <b className="ml-auto min-w-[19px] rounded-[5px] bg-surface text-center text-[10px]">
                        {count(path)}
                      </b>
                    )}
                  </button>
                ))}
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
            <Button variant="ghost" onClick={async () => { if (await confirmDiscard()) logout(); }}>
              <LogOut size={16} />
              退出控制面
            </Button>
            <small className="block font-normal wrap-anywhere text-xs text-muted pl-2.5">
              Vane · {query.data?.health.version || "0.3.0"}
            </small>
          </div>
        </aside>
        <main className="mx-auto w-full min-w-0 max-w-[1600px] px-4 py-6 md:px-6 md:py-7 lg:px-10 lg:py-8">
          <header className="mb-4 md:flex md:items-center md:justify-between md:gap-5">
            <div>
              <span className="text-[10px] tracking-[2.5px] text-muted">
                VANE / CONTROL CENTER
              </span>
              <h1 className="text-[25px] leading-normal font-bold tracking-[-0.7px] md:text-2xl">
                {titles[route.page] || "总览"}
              </h1>
              <small className="block font-normal wrap-anywhere text-xs text-muted">
                你的媒体，直接抵达。
              </small>
            </div>
            <div className="mt-[18px] flex items-end justify-between gap-2.5 md:mt-0">
              <label className="flex min-w-[100px] flex-1 flex-col gap-1.5 self-start text-[11px] font-medium text-muted md:flex-none">
                自动刷新
                <Select
                  aria-label="自动刷新"
                  value={seconds}
                  onChange={(e) => setSeconds(Number(e.target.value))}
                >
                  <option value={0}>关闭</option>
                  <option value={10}>每 10 秒</option>
                  <option value={30}>每 30 秒</option>
                  <option value={60}>每 60 秒</option>
                </Select>
              </label>
              <Button
                variant="secondary"
                aria-label="刷新"
                onClick={() => dispatchEvent(new Event("vane:refresh"))}
              >
                <RefreshCw size={16} />
                刷新
              </Button>
            </div>
          </header>
          {query.at && (
            <small className="block font-normal wrap-anywhere text-muted mt-2.5 mb-5 text-left text-[11px] md:mt-0 md:text-right">
              上次更新：{date(query.at)}
            </small>
          )}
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
            key={route.page + ":" + (route.id || "")}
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
              <OperationsPage key={route.key} />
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
  const [token, setToken] = useState(""),
    [message, setMessage] = useState("");
  const logout = useCallback((expired = false) => {
    setToken("");
    setMessage(expired ? "管理员令牌已失效或已轮换，请重新输入" : "");
  }, []);
  return (
    <>
      {token ? (
        <Console token={token} logout={logout} />
      ) : (
        <LoginPage message={message} onLogin={setToken} />
      )}
      <ToastViewport />
    </>
  );
}
createRoot(document.getElementById("root")!).render(<App />);
