import { useRoute } from "../../lib/router";
import { resolveRoute } from "../../lib/navigation";
import { AccountsPage } from "../accounts/AccountsPage";
import { DownloadsPage } from "../downloads/DownloadsPage";
import { OrganizerPage } from "./OrganizerPage";

export function StoragePage() {
  const route = useRoute();
  const resolved = resolveRoute(route);
  const sub = resolved.sub;

  if (sub === "downloads") return <DownloadsPage />;
  if (sub === "files") return <OrganizerPage key="files" browser />;
  if (sub === "organizer") return <OrganizerPage />;
  return <AccountsPage />;
}
