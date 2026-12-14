import {
  Activity,
  Inbox,
  DownloadCloud,
  Cloud,
  FolderSync,
  LayoutDashboard,
  PlayCircle,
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
    group: "日常工作",
    items: [
      { id: "overview", label: "首页", icon: LayoutDashboard },
      { id: "tasks", label: "同步任务", icon: FolderSync },
      { id: "storage/organizer", label: "收件箱整理", icon: Inbox },
      { id: "storage/downloads", label: "云下载", icon: DownloadCloud },
      { id: "activity", label: "记录与文件", icon: Activity },
    ],
  },
  {
    group: "连接与设置",
    items: [
      { id: "storage", label: "网盘账号", icon: Cloud },
      { id: "media", label: "媒体与播放", icon: PlayCircle },
      { id: "settings", label: "系统设置", icon: Settings },
    ],
  },
] as const;

export function currentDestination(route: ResolvedRoute) {
  const id = route.nav === "storage" && ["organizer", "downloads"].includes(route.sub)
    ? `storage/${route.sub}` : route.nav;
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
        route.id === "downloads" || route.id === "drivers" || route.id === "organizer"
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
      const valid = [
        "nas",
        "notifications",
        "retention",
        "resources",
        "diagnostics",
        "webhook",
        "nodes",
        "reference",
      ];
      return {
        nav: "settings",
        sub: route.id && valid.includes(route.id) ? route.id : "notifications",
      };
    }
    default:
      return { nav: "overview", sub: "overview" };
  }
}
