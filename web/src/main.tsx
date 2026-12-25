import { formatError } from "./lib/format";
import { VaneMark } from "./components/ui/VaneMark";
import { Button } from "./components/ui/Button";
import { Badge, type Tone } from "./components/ui/Badge";
import { CommandPalette, type CommandItem } from "./components/ui/CommandPalette";
import { DownloadDialog } from "./pages/downloads/DownloadDialog";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import {
  LogOut,
  RefreshCw,
  Menu,
  Plus,
  Ellipsis,
  LayoutDashboard,
  FolderOpen,
  DownloadCloud,
  Sun,
  Moon,
  Monitor,
  Search,
  FolderSync,
  PlayCircle,
  Cloud,
  X,
} from "lucide-react";
import {
  client,
  restoreSession,
  endSession,
  type BrowserSession,
  type Overview,
  type Task,
  type Server as MediaServer,
  type Account,
} from "./api";
import { useRoute, navigate } from "./lib/router";
import { navGroups, currentDestination, resolveRoute, type Destination } from "./lib/navigation";
import { ConsoleContext } from "./lib/console";
import { usePollingQuery } from "./hooks/usePollingQuery";
import { toast, ToastViewport } from "./components/ui/Toast";
import { ConfirmDialog } from "./components/ui/ConfirmDialog";
import { confirmDiscard } from "./hooks/useUnsavedChanges";
import { LoginPage } from "./pages/LoginPage";
import { OverviewPage } from "./pages/OverviewPage";
import { StoragePage } from "./pages/storage/StoragePage";
import { TasksPage } from "./pages/tasks/TasksPage";
import { MediaPage } from "./pages/media/MediaPage";
import { ActivityPage, FilesPage } from "./pages/AuditPages";
import { SettingsPage } from "./pages/SettingsPage";
import { driverOf } from "./lib/drivers";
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

const pollSteps = [null, 10, 30, 60, 0] as const;
function autoRefresh(overview?: Overview) {
  const counts = overview?.counts;
  return Number(counts?.active_runs) > 0 || Number(counts?.events_pending) > 0 ? 10 : 30;
}

function useConsoleIdle() {
  const [idle, setIdle] = useState(false);
  useEffect(() => {
    let timer: number | undefined;
    let deadline = 0;
    const check = () => {
      const remaining = deadline - performance.now();
      if (remaining > 0) {
        timer = window.setTimeout(check, remaining);
        return;
      }
      timer = undefined;
      setIdle(true);
    };
    const activity = () => {
      if (document.visibilityState !== "visible") {
        window.clearTimeout(timer);
        timer = undefined;
        return;
      }
      // Pointer movement only advances the deadline, without restarting a timer per pixel.
      deadline = performance.now() + 120_000;
      if (timer !== undefined) return;
      setIdle(false);
      timer = window.setTimeout(check, 120_000);
    };
    const events = ["pointerdown", "pointermove", "keydown", "wheel", "touchstart", "visibilitychange"];
    for (const event of events)
      document.addEventListener(event, activity, { capture: true, passive: true });
    activity();
    return () => {
      window.clearTimeout(timer);
      for (const event of events) document.removeEventListener(event, activity, true);
    };
  }, []);
  return idle;
}

function Console({
  session,
  updateSession,
  logout,
  expired,
}: {
  session: BrowserSession;
  updateSession: (session: BrowserSession) => void;
  logout: () => Promise<void>;
  expired: () => void;
}) {
  const route = useRoute();
  const resolved = resolveRoute(route);
  const destination = currentDestination(resolved);
  const [poll, setPoll] = useState<(typeof pollSteps)[number]>(null);
  const [theme, setTheme] = useState<Theme>(savedTheme);
  const [drawer, setDrawer] = useState(false);
  const [cmdOpen, setCmdOpen] = useState(false);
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

  const idle = useConsoleIdle();
  const query = usePollingQuery<Overview>(call, "/api/v1/overview", overview => {
    if (idle && Number(overview?.counts?.active_runs ?? 0) === 0) return 0;
    return poll ?? autoRefresh(overview);
  });
  // The overview follows active runs. Other pages opt in only for visible work.
  const seconds = idle ? 0 : query.seconds;
  const idlePaused = idle && poll !== 0;
  const quickTasks = usePollingQuery<Task[]>(
    call,
    cmdOpen ? "/api/v1/sync-tasks" : null,
  );
  const quickServers = usePollingQuery<MediaServer[]>(
    call,
    cmdOpen ? "/api/v1/media-servers" : null,
  );
  const quickAccounts = usePollingQuery<Account[]>(
    call,
    cmdOpen ? "/api/v1/accounts" : null,
  );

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
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setCmdOpen((v) => !v);
      } else if (event.key === "Escape" && drawer) {
        setDrawer(false);
      }
    };
    addEventListener("keydown", onKey);
    return () => removeEventListener("keydown", onKey);
  }, [drawer]);

  const indicator = (
    section: Destination,
  ): { value: string; label: string; tone: Tone } | undefined => {
    const c = query.data?.counts;
    if (!c) return;
    const positive = (key: string) => c[key] !== undefined && c[key] !== "0";
    if (section === "storage/organizer" && positive("organizer_needs_review")) {
      const value = c.organizer_needs_review;
      return { value, label: `整理写入待核验 ${value}`, tone: "warn" };
    }
    if (section === "settings") {
      const notices = [
        ["accounts_reauth_required", "需重新授权"],
        ["accounts_expiring_soon", "授权即将到期"],
        ["events_coverage_gap", "事件覆盖缺口"],
      ]
        .filter(([key]) => positive(key))
        .map(([key, label]) => `${label} ${c[key]}`);
      if (notices.length)
        return {
          value: "!",
          label: notices.join("，"),
          tone: positive("accounts_reauth_required") ? "danger" : "warn",
        };
    }
    if (section === "tasks") {
      if (positive("active_runs"))
        return { value: c.active_runs, label: `活动运行 ${c.active_runs}`, tone: "info" };
      if (positive("events_needs_review"))
        return {
          value: c.events_needs_review,
          label: `待核对事件 ${c.events_needs_review}`,
          tone: "warn",
        };
    }
    if (section === "activity/files" && positive("conflict_files")) {
      return { value: c.conflict_files, label: `文件冲突 ${c.conflict_files}`, tone: "danger" };
    }
    if (section === "activity" && positive("pending_deletes")) {
      return { value: c.pending_deletes, label: `待审批 ${c.pending_deletes}`, tone: "warn" };
    }
  };

  const extraCommands = useMemo<CommandItem[]>(() => {
    const out: CommandItem[] = [];
    for (const t of quickTasks.data || []) {
      out.push({
        id: `task-${t.id}`,
        group: "同步目录",
        label: t.name,
        hint: `${t.remote_root_path} → ${t.local_root}`,
        keywords: `task ${t.remote_root_path} ${t.local_root}`,
        icon: FolderSync,
        run: () => {
          setCmdOpen(false);
          navigate(`tasks/${t.id}/sync`);
        },
      });
    }
    for (const s of quickServers.data || []) {
      out.push({
        id: `server-${s.id}`,
        group: "媒体服务器",
        label: s.name,
        hint: `${s.server_kind} · ${s.upstream_url}`,
        keywords: `server ${s.server_kind} ${s.route_host || ""}`,
        icon: PlayCircle,
        run: () => {
          setCmdOpen(false);
          navigate(`media/servers/${s.id}`);
        },
      });
    }
    for (const a of quickAccounts.data || []) {
      const drv = driverOf(a);
      out.push({
        id: `account-${a.id}`,
        group: "网盘账号",
        label: a.name,
        hint: `${drv.name} · ${a.status}`,
        keywords: `storage account ${drv.id} ${drv.name}`,
        icon: Cloud,
        run: () => {
          setCmdOpen(false);
          navigate(`storage/sources/${a.id}`);
        },
      });
    }
    return out;
  }, [quickAccounts.data, quickServers.data, quickTasks.data]);

  const [downloadAccount, openDownload] = useState<string | null>(null);
  const downloadReceipt = useRef<((receipt: import("./lib/console").DownloadReceipt) => boolean) | null>(null);
  const context = useMemo(
    () => ({
      call,
      session,
      updateSession,
      openDownload,
      downloadReceipt,
      signal: controller.signal,
      seconds,
      idlePaused,
      overview: query.data,
      refresh: query.reload,
    }),
    [call, session, updateSession, controller, seconds, idlePaused, query.data, query.reload],
  );

  const downloadBlocked = query.data?.recovery?.held;
  const addDownload = () => {
    const account = destination?.id === "storage/downloads"
      ? route.query.get("account_id") || resolved.itemId : "";
    openDownload(account || "");
    setDrawer(false);
  };

  const cyclePolling = () => {
    setPoll(pollSteps[(pollSteps.indexOf(poll) + 1) % pollSteps.length]);
  };

  return (
    <ConsoleContext.Provider value={context}>
      <ConfirmDialog />
      <CommandPalette
        call={call}
        open={cmdOpen}
        onClose={() => setCmdOpen(false)}
        onTheme={setTheme}
        extra={extraCommands}
      />

      <div className="min-h-screen md:grid md:grid-cols-[224px_minmax(0,1fr)]">
        {drawer && (
          <button
            aria-label="收起导航遮罩"
            className="fixed inset-x-0 top-14 bottom-0 z-20 bg-black/40 backdrop-blur-[2px] md:hidden"
            onClick={() => setDrawer(false)}
          />
        )}

        {/* Sidebar */}
        <aside
          id="console-navigation"
          className={
            "fixed top-14 bottom-0 left-0 z-30 w-[min(280px,calc(100%-48px))] flex-col overflow-y-auto border-r border-line bg-sidebar p-3 shadow-float md:sticky md:top-0 md:bottom-auto md:z-auto md:h-screen md:w-auto md:px-3 md:py-4 md:shadow-none " +
            (drawer ? "flex" : "hidden md:flex")
          }
        >
          <div className="mb-6 flex items-center justify-between px-2">
            <a
              href="#/overview"
              className="flex items-center gap-2.5 text-xl font-semibold tracking-[-0.03em] text-ink hover:no-underline"
            >
              <VaneMark />
              <span>Vane</span>
            </a>
            <span className="font-mono text-[10px] text-muted">
              {query.data?.health.version || ""}
            </span>
          </div>

          <button
            type="button"
            onClick={() => {
              setDrawer(false);
              setCmdOpen(true);
            }}
            className="mb-4 hidden w-full cursor-pointer items-center justify-between rounded-lg border border-line bg-surface px-2.5 py-1.5 text-xs text-muted transition-colors hover:border-line-strong hover:text-ink md:flex"
          >
            <span className="inline-flex items-center gap-2">
              <Search size={13} />
              <span>搜索功能或任务</span>
            </span>
            <kbd className="rounded border border-line bg-subtle px-1.5 py-0.5 font-mono text-[10px]">
              ⌘K
            </kbd>
          </button>

          <div className="mb-4 hidden md:grid"><Button disabled={downloadBlocked} title={downloadBlocked ? "维护或恢复保护中，暂不可添加下载" : undefined} onClick={addDownload}>
            <Plus size={16} />添加下载
          </Button></div>
          <nav aria-label="主导航" className="flex-1 space-y-5">
            {navGroups.map((group) => (
              <div key={group.group}>
                <div className="mb-1.5 px-2.5 text-[11px] font-medium text-muted">
                  {group.group}
                </div>
                <div className="space-y-0.5">
                  {group.items.map(({ id, label, icon: Icon }) => {
                    const badge = indicator(id);
                    const active = destination?.id === id;
                    return (
                      <button
                        type="button"
                        key={id}
                        aria-current={active ? "page" : undefined}
                        onClick={() => {
                          navigate(id);
                          setDrawer(false);
                        }}
                        className={`flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-3 py-2.5 text-sm font-medium transition-colors focus-visible:outline-2 focus-visible:outline-accent ${
                          active
                            ? "bg-accent-soft font-semibold text-accent"
                            : "text-secondary hover:bg-subtle hover:text-ink"
                        }`}
                      >
                        <Icon
                          size={16}
                          className={active ? "text-accent" : "text-muted"}
                        />
                        <span className="truncate">{label}</span>
                        {badge && (
                          <span
                            className="ml-auto"
                            title={badge.label}
                            aria-label={badge.label}
                          >
                            <Badge tone={badge.tone}>{badge.value}</Badge>
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </nav>

          {/* Sidebar Footer */}
          <div className="mt-4 space-y-2.5 border-t border-line pt-3">
            <div
              role="group"
              aria-label="外观切换"
              className="grid grid-cols-3 gap-0.5 rounded-lg border border-line bg-surface p-0.5"
            >
              {(
                [
                  ["light", "浅色", Sun],
                  ["dark", "深色", Moon],
                  ["system", "系统", Monitor],
                ] as const
              ).map(([value, label, Icon]) => (
                <button
                  key={value}
                  type="button"
                  title={label}
                  aria-label={`外观：${label}`}
                  aria-pressed={theme === value}
                  onClick={() => setTheme(value)}
                  className={`flex cursor-pointer items-center justify-center gap-1 rounded-md py-1 text-[11px] font-medium transition-colors ${
                    theme === value
                      ? "bg-subtle text-ink"
                      : "text-muted hover:text-ink"
                  }`}
                >
                  <Icon size={12} />
                  <span>{label}</span>
                </button>
              ))}
            </div>

            <div className="flex items-center justify-between gap-2 px-1">
              <span
                className="truncate text-[11px] text-muted"
                title={`会话最晚到期 ${date(session.expires_at)}`}
              >
                会话至{" "}
                {new Date(session.expires_at).toLocaleTimeString("zh-CN", {
                  hour: "2-digit",
                  minute: "2-digit",
                  hour12: false,
                })}
              </span>
              <Button
                variant="ghost"
                size="sm"
                loading={loggingOut}
                onClick={async () => {
                  if (logoutPending.current) return;
                  logoutPending.current = true;
                  try {
                    if (!(await confirmDiscard())) return;
                    setLoggingOut(true);
                    await logout();
                  } catch (error) {
                    toast(
                      "退出未完成，当前会话仍保留，请重试：" + formatError(error),
                      true,
                    );
                  } finally {
                    logoutPending.current = false;
                    setLoggingOut(false);
                  }
                }}
              >
                <LogOut size={13} />
                退出
              </Button>
            </div>
          </div>
        </aside>

        {/* Main Content */}
        <div className="flex min-w-0 flex-col">
          <header className="sticky top-0 z-20 flex h-14 items-center gap-1 border-b border-line bg-surface/95 px-3 backdrop-blur-md md:h-16 md:px-6 lg:px-8">
            <Button
              className="md:hidden"
              variant="ghost"
              size="icon"
              aria-label={drawer ? "关闭导航" : "打开导航"}
              aria-expanded={drawer}
              aria-controls="console-navigation"
              onClick={() => setDrawer(!drawer)}
            >
              {drawer ? <X size={18} /> : <Menu size={18} />}
            </Button>
            <h1 className="min-w-0 flex-1 truncate text-lg md:text-xl font-semibold tracking-[-0.01em] text-ink">
              {destination?.label}
            </h1>

            <div className="flex shrink-0 items-center gap-1 md:gap-2">
              <Button
                className="md:hidden"
                variant="ghost"
                size="icon"
                aria-label="快捷命令"
                onClick={() => setCmdOpen(true)}
              >
                <Search size={16} />
              </Button>
              <button
                type="button"
                onClick={cyclePolling}
                title={
                  query.at
                    ? `上次更新 ${date(query.at)} · 点击切换自动刷新间隔`
                    : "点击切换自动刷新间隔"
                }
                className="inline-flex h-9 cursor-pointer items-center gap-1.5 rounded-full border border-line bg-surface px-2.5 text-[11px] font-medium text-secondary transition-colors hover:border-line-strong hover:text-ink"
              >
                <span
                  className={`size-1.5 rounded-full ${
                    query.error
                      ? "bg-warn"
                      : seconds > 0
                        ? "bg-good"
                        : "bg-muted"
                  }`}
                  aria-hidden="true"
                />
                <span className="font-mono tabular-nums">
                  {idlePaused ? (query.seconds ? "仅更新进度" : "空闲暂停") : poll === null ? `自动 ${seconds}s` : seconds > 0 ? `${seconds}s` : "已暂停"}
                </span>
              </button>
              <Button
                variant="secondary"
                size="icon"
                aria-label="刷新数据"
                onClick={() => dispatchEvent(new Event("vane:refresh"))}
              >
                <RefreshCw size={13} />
              </Button>
            </div>
          </header>

          <main className="mx-auto w-full min-w-0 max-w-[1440px] flex-1 px-4 pt-5 pb-[calc(6rem+env(safe-area-inset-bottom))] md:pb-20 md:px-6 lg:px-8 lg:pt-6">
            {query.error && (
              <p
                className="mb-4 rounded-xl border border-warn-line bg-warn-soft px-3.5 py-2.5 text-xs text-warn wrap-anywhere"
                role="alert"
              >
                {query.data ? "数据可能过期，保留上次快照" : "首页概况读取失败"} · {query.error}
                <button className="ml-2 underline" disabled={query.loading} onClick={() => void query.reload()}>重新读取概况</button>
              </p>
            )}

            <div
              className="min-w-0"
              key={
                resolved.nav === "settings" || resolved.nav === "tasks"
                  ? resolved.nav
                  : `${resolved.nav}:${resolved.sub}:${resolved.itemId || ""}`
              }
            >
              {destination?.id === "settings" && resolved.nav !== "settings" &&
                <button className="mb-3 cursor-pointer text-sm font-medium text-accent" onClick={() => navigate("settings")}>‹ 全部设置</button>}
              {destination?.id === "activity" ? (
                <ActivityPage />
              ) : resolved.nav === "tasks" ? (
                <TasksPage />
              ) : resolved.nav === "storage" ? (
                <StoragePage />
              ) : resolved.nav === "media" ? (
                <MediaPage />
              ) : resolved.nav === "activity" ? (
                <FilesPage key={route.key} />
              ) : resolved.nav === "settings" ? (
                <SettingsPage />
              ) : (
                query.error && !query.data ? null : <OverviewPage />
              )}
            </div>
          </main>
          {!drawer && <nav aria-label="底部导航" className="fixed inset-x-0 bottom-0 z-20 grid grid-cols-5 border-t border-line bg-surface pb-[env(safe-area-inset-bottom)] md:hidden">
            {([
              ["overview", "首页", LayoutDashboard],
              ["storage/files", "网盘", FolderOpen],
              ["add", "添加下载", Plus],
              ["storage/downloads", "下载", DownloadCloud],
              ["more", "更多", Ellipsis],
            ] as const).map(([id, label, Icon]) => {
              const active = id === destination?.id;
              return <button key={id} type="button" aria-label={label}
                aria-current={active ? "page" : undefined}
                disabled={id === "add" && downloadBlocked}
                aria-controls={id === "more" ? "console-navigation" : undefined}
                onClick={() => id === "more" ? setDrawer(true) : id === "add" ? addDownload() : navigate(id)}
                className={`flex h-16 min-w-0 flex-col items-center justify-center gap-1 text-xs font-medium disabled:opacity-50 ${active ? "text-accent" : "text-secondary"}`}>
                {id === "add" ? <span className="rounded-full bg-primary-bg p-2.5 text-primary-fg"><Icon size={22}/></span>
                  : <><Icon size={20}/>{label}</>}
              </button>;
            })}
          </nav>}
        </div>
      </div>
      <DownloadDialog requested={downloadAccount} onClose={() => openDownload(null)} />
    </ConsoleContext.Provider>
  );
}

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
        <Console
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
