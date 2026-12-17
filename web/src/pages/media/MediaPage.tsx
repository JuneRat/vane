import type { Task, Server } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useConsole } from "../../lib/console";
import { Diagnostics } from "../Diagnostics";
import { Button } from "../../components/ui/Button";
import { Connections } from "../Connections";
import { Tabs } from "../../components/ui/Tabs";
import { navigate, useRoute } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { ServersPage } from "../servers/ServersPage";
import { PlaybackFailuresPage } from "../PlaybackFailuresPage";
import { PlaybackPoliciesSection } from "../settings/PolicySettings";

export function MediaPage() {
  const route = useRoute();
  const resolved = resolveRoute(route);
  const sub = resolved.sub;
  const serverId = resolved.itemId;

  if (sub === "servers") return (
    <div className="space-y-5">
      {!serverId && <Connections section="media/servers" />}
      <ServersPage serverId={serverId} />
    </div>
  );

  return (
    <div className="space-y-5">
      <Tabs label="播放与诊断" value={sub}
        items={[["diagnostics", "播放监控"], ["check", "链路自检"], ["rules", "播放规则"]]}
        onChange={next => {
          if (next === sub) return;
          if (next === "rules") return navigate("media/rules");
          const checking = next === "check";
          navigate(checking ? "settings/diagnostics" : "media/diagnostics", {
            task_id: route.query.get("task_id") || "",
            [checking ? "media_server_id" : "server_id"]:
              route.query.get(checking ? "server_id" : "media_server_id") || "",
          });
        }}
      />
      {sub === "diagnostics" ? <PlaybackFailuresPage key={route.key} />
        : sub === "check" ? <PlaybackCheck key={route.key} />
        : <PlaybackPoliciesSection />}
    </div>
  );
}

function PlaybackCheck() {
  const { call } = useConsole();
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks");
  const servers = usePollingQuery<Server[]>(call, "/api/v1/media-servers");
  return tasks.error || servers.error ? (
    <div role="alert" className="space-y-3 text-sm text-warn">
      {tasks.error && <p>同步任务读取失败，请检查服务状态。</p>}
      {servers.error && <p>媒体服务器读取失败，请检查服务状态。</p>}
      <Button disabled={tasks.loading || servers.loading} onClick={() => {
        void tasks.reload();
        void servers.reload();
      }}>重新读取配置</Button>
    </div>
  ) : tasks.data && servers.data ? (
    <Diagnostics
      call={call}
      tasks={tasks.data}
      servers={servers.data}
    />
  ) : (
    <p className="py-6 text-xs text-muted">正在读取配置…</p>
  );
}
