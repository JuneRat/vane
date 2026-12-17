import { navigate } from "../lib/router";
import { Tabs } from "../components/ui/Tabs";

export function Connections({ section }: { section: string }) {
  return <Tabs label="连接管理" value={section} onChange={next => navigate(next)}
    items={[["storage/sources", "网盘账号"], ["media/servers", "媒体服务器"], ["storage/drivers", "驱动配置"]]} />;
}
