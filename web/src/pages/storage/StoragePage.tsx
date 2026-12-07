import { navigate, useRoute } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { Tabs } from "../../components/ui/Tabs";
import { AccountsPage } from "../accounts/AccountsPage";
import { DownloadsPage } from "../downloads/DownloadsPage";
import { DriversSettings } from "../settings/DriversSettings";
import { OrganizerPage } from "./OrganizerPage";

export function StoragePage() {
  const route = useRoute();
  const resolved = resolveRoute(route);
  const sub = resolved.sub;

  // Source detail view owns its own header & sub-tabs cleanly
  if (sub === "sources" && resolved.itemId) {
    return <AccountsPage />;
  }

  return (
    <div className="space-y-5">
      <Tabs
        items={[
          ["sources", "存储源"],
          ["downloads", "云下载"],
          ["organizer", "收件箱整理"],
          ["drivers", "驱动配置"],
        ]}
        value={sub}
        onChange={(next) => navigate(`storage/${next}`)}
      />

      {sub === "downloads" ? (
        <DownloadsPage />
      ) : sub === "organizer" ? (
        <OrganizerPage />
      ) : sub === "drivers" ? (
        <DriversSettings />
      ) : (
        <AccountsPage />
      )}
    </div>
  );
}
