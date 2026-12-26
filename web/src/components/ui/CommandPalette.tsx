import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  Activity,
  Cloud,
  DownloadCloud,
  FolderSync,
  HardDrive,
  LayoutDashboard,
  Moon,
  PlayCircle,
  Search,
  Settings,
  Sun,
  Monitor,
  ArrowRight,
  ScrollText,
  ShieldCheck,
  Stethoscope,
} from "lucide-react";
import type { Call, ManagedFilePage } from "../../api";
import { navigate } from "../../lib/router";

export type CommandItem = {
  id: string;
  group: string;
  label: string;
  hint?: string;
  keywords?: string;
  icon: typeof LayoutDashboard;
  run: () => void;
};

export function CommandPalette({
  open,
  onClose,
  onTheme,
  call,
  extra = [],
}: {
  open: boolean;
  onClose: () => void;
  onTheme: (t: "light" | "dark" | "system") => void;
  call: Call;
  extra?: CommandItem[];
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState<string>();

  const [matches, setMatches] = useState<{term: string; page?: ManagedFilePage}>();
  const term = open ? query.trim() : "";
  useEffect(() => {
    if (!term) return;
    const controller = new AbortController();
    const timer = window.setTimeout(async () => {
      const params = new URLSearchParams({category: "VIDEO", status: "ACTIVE", limit: "8", q: term});
      try {
        const page = await call<ManagedFilePage>(`/api/v1/media-files?${params}`, "GET", undefined, controller.signal);
        if (!controller.signal.aborted) setMatches({term, page});
      } catch {
        if (!controller.signal.aborted) setMatches({term});
      }
    }, 250);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [call, term]);

  const items = useMemo<CommandItem[]>(() => {
    const go = (path: string, params?: Record<string, string>) => () => {
      onClose();
      navigate(path, params);
    };
    const base: CommandItem[] = [
      { id: "nav-overview", group: "页面导航", label: "首页", hint: "最近影片、待办与进度", keywords: "overview home dashboard", icon: LayoutDashboard, run: go("overview") },
      { id: "nav-tasks", group: "页面导航", label: "同步目录", hint: "入库、事件与 MediaInfo 预热", keywords: "媒体库 同步任务 tasks sync prewarm strm", icon: FolderSync, run: go("tasks") },
      { id: "nav-tasks-new", group: "快捷操作", label: "新建同步目录", hint: "选择网盘目录和本地输出位置", keywords: "new task create", icon: FolderSync, run: go("tasks/new") },
      { id: "nav-accounts", group: "页面导航", label: "网盘账号", hint: "添加账号、更新授权与调整限流", keywords: "storage accounts 115 driver 存储源", icon: Cloud, run: go("storage/sources") },
      { id: "nav-files", group: "页面导航", label: "网盘文件管理", hint: "选择文件和文件夹应用整理策略", keywords: "网盘 文件 归档 files", icon: FolderSync, run: go("storage/files") },
      { id: "nav-organizer", group: "页面导航", label: "整理", hint: "试跑规则、预演归档、设置 AI 命名", keywords: "整理 归档 规则 AI 命名 organizer", icon: FolderSync, run: go("storage/organizer") },
      { id: "nav-downloads", group: "快捷操作", label: "云下载", hint: "提交下载链接，查看下载进度", keywords: "storage downloads offline magnet 115", icon: DownloadCloud, run: go("storage/downloads") },
      { id: "nav-drivers", group: "快捷操作", label: "配置存储驱动（115 App ID）", hint: "管理驱动级全局凭据与能力", keywords: "storage drivers 115 app id", icon: HardDrive, run: go("storage/drivers") },
      { id: "nav-media", group: "页面导航", label: "媒体服务器", hint: "Emby / Jellyfin 连接与路由", keywords: "servers media emby jellyfin playback 302", icon: PlayCircle, run: go("media") },
      { id: "nav-playback-diag", group: "快捷操作", label: "播放诊断", hint: "播放监控、链路自检、播放规则", keywords: "playback failure diag", icon: PlayCircle, run: go("media/diagnostics") },
      { id: "nav-activity", group: "页面导航", label: "活动记录", hint: "运行记录、播放诊断、删除审批、日志", keywords: "activity runs files approvals logs", icon: Activity, run: go("activity") },
      { id: "nav-approvals", group: "快捷操作", label: "处理删除审批", hint: "审核待删托管文件", keywords: "approvals delete", icon: ShieldCheck, run: go("activity/approvals") },
      { id: "nav-logs", group: "快捷操作", label: "实时服务与播放日志", hint: "搜索 302 与系统日志", keywords: "logs", icon: ScrollText, run: go("activity/logs") },
      { id: "nav-settings", group: "页面导航", label: "设置", hint: "NAS 地址、安全与密码、通知告警、内部取源", keywords: "settings system operations webhook", icon: Settings, run: go("settings") },
      { id: "nav-security", group: "快捷操作", label: "安全与密码", hint: "修改管理密码", keywords: "security password 密码 安全", icon: ShieldCheck, run: go("settings/security") },
      { id: "nav-integration", group: "页面导航", label: "API 与集成", hint: "管理分域 API 密钥和 Webhook", keywords: "api key token 密钥 推送", icon: ShieldCheck, run: go("settings/webhook") },
      { id: "nav-diag", group: "快捷操作", label: "运行部署自检", hint: "检查写入、同步目录映射与 302 播放", keywords: "diagnostics check", icon: Stethoscope, run: go("settings/diagnostics") },
      ...extra,
      { id: "theme-light", group: "外观", label: "切换到浅色外观", keywords: "theme light", icon: Sun, run: () => { onTheme("light"); onClose(); } },
      { id: "theme-dark", group: "外观", label: "切换到深色外观", keywords: "theme dark", icon: Moon, run: () => { onTheme("dark"); onClose(); } },
      { id: "theme-system", group: "外观", label: "外观跟随系统", keywords: "theme system", icon: Monitor, run: () => { onTheme("system"); onClose(); } },
    ];
    const q = query.trim().toLowerCase();
    if (!q) return base;
    const commands = base
      .filter((item) =>
        `${item.label} ${item.hint || ""} ${item.keywords || ""} ${item.group}`
          .toLowerCase()
          .includes(q),
      )
      .sort((a, b) => {
        const aLabel = a.label.toLowerCase().includes(q) ? 0 : 1;
        const bLabel = b.label.toLowerCase().includes(q) ? 0 : 1;
        return aLabel - bLabel;
      });
    if (matches?.term === term) {
      for (const file of matches.page?.items ?? []) {
        const task = extra.find(item => item.id === `task-${file.task_id}`);
        commands.push({
          id: `film-${file.id}`, group: "已入库影片", icon: PlayCircle,
          label: file.remote_rel_path.split("/").pop() || file.remote_rel_path,
          hint: [task?.label, file.local_rel_path || file.remote_rel_path].filter(Boolean).join(" · "),
          run: () => { onClose(); navigate("activity/files", {file: file.id, task_id: file.task_id}); },
        });
      }
    }
    return commands;
  }, [extra, onClose, onTheme, query, matches, term]);

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open) {
      setQuery("");
      setMatches(undefined);
      setActive(undefined);
      if (!dialog.open) dialog.showModal();
      setTimeout(() => inputRef.current?.focus(), 0);
    } else if (dialog.open) {
      dialog.close();
    }
  }, [open]);

  const listId = useId();
  const bounded = Math.max(0, items.findIndex(item => item.id === active));
  const selectedId = items.length ? listId + "-" + items[bounded].id : undefined;
  useEffect(() => {
    if (open && selectedId) document.getElementById(selectedId)?.scrollIntoView({ block: "nearest" });
  }, [open, selectedId, bounded]);

  if (!open) return null;
  return (
    <dialog
      ref={ref}
      aria-label="快捷命令面板"
      className="vane-modal-anim m-auto mt-[12vh] w-[min(560px,calc(100vw-32px))] overflow-hidden rounded-2xl border border-line bg-surface p-0 text-ink shadow-float"
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      onClick={(e) => {
        if (e.target === ref.current) onClose();
      }}
    >
      <div className="flex items-center gap-2.5 border-b border-line px-4 py-3">
        <Search size={16} className="shrink-0 text-muted" />
        <input
          ref={inputRef}
          type="search"
          role="combobox"
          aria-label="搜索影片、同步目录、账号或功能"
          aria-controls={listId}
          aria-expanded="true"
          aria-autocomplete="list"
          aria-activedescendant={selectedId}
          value={query}
          onChange={(e) => {
            setMatches(undefined);
            setQuery(e.target.value);
            setActive(undefined);
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            if (e.key === "ArrowDown") {
              e.preventDefault();
              if (items.length) setActive(items[(bounded + 1) % items.length].id);
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              if (items.length) setActive(items[(bounded + items.length - 1) % items.length].id);
            } else if (e.key === "Enter" && items[bounded]) {
              e.preventDefault();
              items[bounded].run();
            }
          }}
          placeholder="搜索影片、同步目录、账号或功能…"
          className="w-full bg-transparent text-sm text-ink placeholder:text-muted outline-none"
        />
        <kbd className="rounded border border-line bg-subtle px-1.5 py-0.5 font-mono text-[10px] text-muted">
          ESC
        </kbd>
      </div>
      <div id={listId} role="listbox" aria-label="搜索结果" className="max-h-[55vh] overflow-y-auto p-2">
        {items.length === 0 ? (
          <p className="px-3 py-8 text-center text-xs text-muted">
            {term && matches?.term !== term ? "正在查找已入库影片…" : term && !matches?.page ? "本地影片查询失败，请重试" : "没有匹配的影片、账号、目录或操作"}
          </p>
        ) : (
          items.map((item, idx) => {
            const Icon = item.icon;
            const prevGroup = idx > 0 ? items[idx - 1].group : null;
            const selected = idx === bounded;
            return (
              <div key={item.id}>
                {item.group !== prevGroup && (
                  <div className="px-2.5 pt-2 pb-1 text-[11px] font-medium text-muted">
                    {item.group}
                  </div>
                )}
                <button
                  type="button"
                  role="option"
                  tabIndex={-1}
                  id={listId + "-" + item.id}
                  aria-selected={selected}
                  onMouseMove={() => setActive(item.id)}
                  onClick={item.run}
                  className={`flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-[13px] transition-colors ${
                    selected ? "bg-accent-soft text-ink" : "text-secondary hover:bg-subtle/60"
                  }`}
                >
                  <Icon size={15} className={selected ? "text-accent" : "text-muted"} />
                  <span className="min-w-0 flex-1 truncate font-medium">{item.label}</span>
                  {item.hint && (
                    <span className="hidden truncate text-xs text-muted sm:inline">
                      {item.hint}
                    </span>
                  )}
                  <ArrowRight size={13} className={`shrink-0 ${selected ? "text-ink" : "opacity-0"}`} />
                </button>
              </div>
            );
          })
        )}
      </div>
    </dialog>
  );
}
