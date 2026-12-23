import {
  Activity,
  PlayCircle,
  Inbox,
  DownloadCloud,
  Cloud,
  FolderSync,
  FolderOpen,
  LayoutDashboard,
  Settings,
} from "lucide-react";

export type NavSection =
  | "overview"
  | "tasks"
  | "storage"
  | "media"
  | "activity"
  | "settings";

export type ResolvedRoute = {
  nav: NavSection;
  sub: string;
  itemId?: string;
  taskSection?: string;
  accountSection?: string;
};

export const navGroups = [
  {
    group: "日常使用",
    items: [
      { id: "overview", label: "首页", icon: LayoutDashboard },
      { id: "tasks", label: "同步目录", icon: FolderSync },
      { id: "storage/files", label: "网盘管理", icon: FolderOpen },
      { id: "storage/downloads", label: "云下载", icon: DownloadCloud },
      { id: "storage/organizer", label: "整理归档", icon: Inbox },
    ],
  },
  {
    group: "连接与播放",
    items: [
      { id: "storage", label: "连接管理", icon: Cloud },
      { id: "media/diagnostics", label: "播放与诊断", icon: PlayCircle },
    ],
  },
  {
    group: "记录与设置",
    items: [
      { id: "activity", label: "文件与记录", icon: Activity },
      { id: "settings", label: "系统设置", icon: Settings },
    ],
  },
] as const;

export type Destination = (typeof navGroups)[number]["items"][number]["id"];

export function currentDestination(route: ResolvedRoute) {
  const id = route.nav === "storage" && ["organizer", "downloads", "files"].includes(route.sub)
    ? `storage/${route.sub}`
    : route.nav === "media"
      ? route.sub === "servers" ? "storage" : "media/diagnostics"
      : route.nav;
  return navGroups.flatMap(group => [...group.items]).find(item => item.id === id);
}

/** Resolves the current workspace routes. */
export function resolveRoute(route: {
  page: string;
  query?: URLSearchParams;
  id?: string;
  section?: string;
}): ResolvedRoute {
  switch (route.page) {
    case "tasks":
      return {
        nav: "tasks",
        sub: route.id ? "detail" : "list",
        itemId: route.id,
        taskSection: route.section || "sync",
      };
    case "storage": {
      const sub =
        route.id === "files" || route.id === "downloads" || route.id === "drivers" || route.id === "organizer"
          ? route.id
          : "sources";
      if (sub === "sources") {
        const itemId =
          route.id === "sources"
            ? route.section
            : route.id && route.id !== "sources"
              ? route.id
              : undefined;
        return {
          nav: "storage",
          sub: "sources",
          itemId,
          accountSection: route.query?.get("tab") || "overview",
        };
      }
      return {
        nav: "storage",
        sub,
        itemId: route.section,
      };
    }
    case "media": {
      const sub =
        route.id === "diagnostics" || route.id === "rules"
          ? route.id
          : "servers";
      const itemId =
        route.id === "servers"
          ? route.section
          : sub === "servers" && route.id && route.id !== "servers"
            ? route.id
            : undefined;
      return { nav: "media", sub, itemId };
    }
    case "activity": {
      const sub =
        route.id && ["runs", "files", "approvals", "logs"].includes(route.id)
          ? route.id
          : "runs";
      return { nav: "activity", sub };
    }
    case "settings": {
      if (route.id === "diagnostics") return { nav: "media", sub: "check" };
      const valid = [
        "nas",
        "security",
        "notifications",
        "retention",
        "resources",
        "webhook",
        "nodes",
        "reference",
      ];
      return {
        nav: "settings",
        sub: route.id && valid.includes(route.id) ? route.id : "nas",
      };
    }
    default:
      return { nav: "overview", sub: "overview" };
  }
}
