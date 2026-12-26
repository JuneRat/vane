import type { Task, Server } from "../../api";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useConsole } from "../../lib/console";
import { Diagnostics } from "../Diagnostics";
import { Button } from "../../components/ui/Button";
import { href, useRoute } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { ServersPage } from "../servers/ServersPage";
import { PlaybackFailuresPage } from "../PlaybackFailuresPage";
import { PlaybackPoliciesSection } from "../settings/PlaybackSettings";

export function MediaPage() {
  const route = useRoute();
  const resolved = resolveRoute(route);
  const sub = resolved.sub;
  const serverId = resolved.itemId;

  if (sub === "servers") return <ServersPage serverId={serverId} />;
  if (sub === "rules") return <PlaybackPoliciesSection />;
  const checking = sub === "check";
  const related = href(checking ? "media/diagnostics" : "settings/diagnostics", {
    task_id: route.query.get("task_id") || "",
    [checking ? "server_id" : "media_server_id"]: route.query.get(checking ? "media_server_id" : "server_id") || "",
  });
  return (
    <div className="space-y-4">
      <a className="text-sm text-accent underline" href={related}>
        {checking ? "查看相关播放诊断" : "前往链路自检"}
      </a>
      {checking ? <PlaybackCheck key={route.key} /> : <PlaybackFailuresPage key={route.key} />}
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
