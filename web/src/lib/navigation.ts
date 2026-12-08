import {
  Activity,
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
    group: "工作台",
    items: [
      { id: "overview", label: "总览", icon: LayoutDashboard },
      { id: "tasks", label: "同步任务", icon: FolderSync },
      { id: "storage", label: "存储", icon: Cloud },
      { id: "media", label: "媒体与播放", icon: PlayCircle },
    ],
  },
  {
    group: "观测与系统",
    items: [
      { id: "activity", label: "活动与文件", icon: Activity },
      { id: "settings", label: "系统设置", icon: Settings },
    ],
  },
] as const;

export const navTitles: Record<NavSection, string> = {
  overview: "总览",
  tasks: "同步任务",
  storage: "存储",
  media: "媒体与播放",
  activity: "活动与文件",
  settings: "系统设置",
};

/**
 * Resolves both canonical routes and legacy hash routes so existing
 * bookmarks, alerts, and deep links keep working seamlessly.
 */
export function resolveRoute(route: {
  page: string;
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
          accountSection: "overview",
        };
      }
      return {
        nav: "storage",
        sub,
        itemId: route.section,
      };
    }
    case "accounts":
      if (route.id && route.section === "offline") {
        return {
          nav: "storage",
          sub: "downloads",
          itemId: route.id,
        };
      }
      return {
        nav: "storage",
        sub: "sources",
        itemId: route.id,
        accountSection: route.section || "overview",
      };
    case "downloads":
      return {
        nav: "storage",
        sub: "downloads",
        itemId: route.id,
      };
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
    case "servers":
      return { nav: "media", sub: "servers", itemId: route.id };
    case "playback":
      return { nav: "media", sub: "diagnostics" };
    case "activity": {
      const sub =
        route.id && ["runs", "files", "approvals", "logs"].includes(route.id)
          ? route.id
          : "runs";
      return { nav: "activity", sub };
    }
    case "runs":
      return { nav: "activity", sub: "runs" };
    case "files":
      return { nav: "activity", sub: "files" };
    case "approvals":
      return { nav: "activity", sub: "approvals" };
    case "logs":
      return { nav: "activity", sub: "logs" };
    case "settings": {
      if (route.id === "drivers") {
        return { nav: "storage", sub: "drivers" };
      }
      const valid = [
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
    case "operations": {
      const valid = ["diagnostics", "webhook", "nodes", "reference"];
      return {
        nav: "settings",
        sub: route.id && valid.includes(route.id) ? route.id : "diagnostics",
      };
    }
    default:
      return { nav: "overview", sub: "overview" };
  }
}
