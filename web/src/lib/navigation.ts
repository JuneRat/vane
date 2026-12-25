import {
  Activity,
  Film,
  Inbox,
  DownloadCloud,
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
      { id: "storage/files", label: "网盘", icon: FolderOpen },
      { id: "storage/downloads", label: "云下载", icon: DownloadCloud },
      { id: "activity/files", label: "媒体文件", icon: Film },
    ],
  },
  {
    group: "自动化与管理",
    items: [
      { id: "storage/organizer", label: "整理", icon: Inbox },
      { id: "tasks", label: "同步目录", icon: FolderSync },
    ],
  },
  {
    group: "记录与设置",
    items: [
      { id: "activity", label: "活动记录", icon: Activity },
      { id: "settings", label: "设置", icon: Settings },
    ],
  },
] as const;

const destinations = navGroups.flatMap(group => [...group.items]);
export type Destination = (typeof destinations)[number]["id"];

// Keep URL parsing separate from menu ownership so existing bookmarks retain their scope.
export function currentDestination({nav, sub}: ResolvedRoute) {
  let id: Destination;
  switch (nav) {
    case "storage":
      id = sub === "files" || sub === "downloads" || sub === "organizer" ? `storage/${sub}` : "settings";
      break;
    case "media":
      id = sub === "diagnostics" ? "activity" : "settings";
      break;
    case "activity":
      id = sub === "files" ? "activity/files" : "activity";
      break;
    default:
      id = nav;
  }
  return destinations.find(item => item.id === id);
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
        "ai",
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
