import { Server, PlayCircle, Stethoscope, Sparkles, Bell, Network, Cpu, ShieldCheck, Webhook, HardDrive } from "lucide-react";
import { Tabs, type TabItem } from "../../components/ui/Tabs";
import { navigate, useRoute } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import type { ReactNode } from "react";

const groups = [
  ["连接与播放", [
    ["storage/drivers", "驱动配置", HardDrive],
    ["media/servers", "媒体服务器", Server],
    ["settings/nas", "NAS 地址", Network],
    ["media/rules", "播放规则", PlayCircle],
    ["settings/diagnostics", "链路自检", Stethoscope],
  ]],
  ["集成与安全", [
    ["settings/ai", "AI 服务", Sparkles],
    ["settings/notifications", "通知告警", Bell],
    ["settings/webhook", "API 与集成", Webhook],
    ["settings/security", "安全与密码", ShieldCheck],
  ]],
  ["系统运维", [["settings/nodes", "系统与维护", Cpu]]],
] as const;

const maintenance: TabItem[] = [
  ["nodes", "服务状态"], ["resources", "并发与后台容量"],
  ["retention", "历史保留"], ["reference", "运维与备份参考"],
];

export function SettingsLayout({ children }: { children: ReactNode }) {
  const route = useRoute();
  const { nav, sub } = resolveRoute(route);
  const system = maintenance.some(([id]) => id === sub);
  const active = system ? "settings/nodes" : sub === "check" ? "settings/diagnostics" : `${nav}/${sub}`;
  const index = nav === "settings" && !route.id;
  return (
    <div className="grid min-w-0 gap-5 lg:grid-cols-[180px_minmax(0,1fr)]">
      <nav aria-label="系统设置导航" className={`${index ? "grid" : "hidden"} content-start gap-5 lg:grid`}>
        {groups.map(([title, items]) => (
          <div key={title} className="grid gap-1">
            <h2 className="px-3 text-xs font-medium text-muted">{title}</h2>
            {items.map(([id, label, Icon]) => (
              <button key={id} type="button" aria-current={active === id ? "page" : undefined}
                onClick={() => navigate(id)}
                className="inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-[10px] px-3 text-left text-base font-medium text-secondary hover:bg-subtle aria-[current=page]:bg-accent-soft aria-[current=page]:text-accent lg:min-h-10 lg:text-sm">
                <Icon size={16} />{label}
              </button>
            ))}
          </div>
        ))}
      </nav>
      <div className={`${index ? "hidden lg:block" : ""} min-w-0 space-y-4`}>
        <button className="min-h-10 cursor-pointer text-sm font-medium text-accent lg:hidden" onClick={() => navigate("settings")}>‹ 设置</button>
        {system && <Tabs label="系统与维护" value={sub} items={maintenance} onChange={value => navigate(`settings/${value}`)} />}
        {children}
      </div>
    </div>
  );
}
