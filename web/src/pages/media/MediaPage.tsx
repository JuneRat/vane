import { Connections } from "../Connections";
import { SegmentedControl } from "../../components/ui/Tabs";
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

  return (
    <div className="space-y-5">
      {!serverId && <Connections section="media/servers" />}
      {!serverId && (
        <SegmentedControl
          label="媒体与播放视图"
          value={sub}
          onChange={(next) => navigate(`media/${next}`)}
          items={[
            ["servers", "媒体服务器"],
            ["diagnostics", "播放诊断"],
            ["rules", "分流与直链改写"],
          ]}
        />
      )}
      {sub === "diagnostics" ? (
        <PlaybackFailuresPage key={route.key} />
      ) : sub === "rules" ? (
        <PlaybackPoliciesSection />
      ) : (
        <ServersPage serverId={serverId} />
      )}
    </div>
  );
}
