import { useRoute } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { Connections } from "../Connections";
import { AccountsPage } from "../accounts/AccountsPage";
import { DownloadsPage } from "../downloads/DownloadsPage";
import { DriversSettings } from "../settings/DriversSettings";
import { OrganizerPage } from "./OrganizerPage";

export function StoragePage() {
  const route = useRoute();
  const resolved = resolveRoute(route);
  const sub = resolved.sub;

  if (sub === "downloads") return <DownloadsPage />;
  if (sub === "files") return <OrganizerPage key="files" browser />;
  if (sub === "organizer") return <OrganizerPage />;
  if (sub === "sources" && resolved.itemId) {
    return <AccountsPage />;
  }

  return (
    <div className="space-y-5">
      <Connections section={`storage/${sub}`} />

      {sub === "drivers" ? <DriversSettings /> : <AccountsPage />}
    </div>
  );
}
