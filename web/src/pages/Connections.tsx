import {useState} from "react";
import {useConsole} from "../lib/console";
import {navigate} from "../lib/router";
import {Tabs} from "../components/ui/Tabs";
import {Button} from "../components/ui/Button";
import {OrganizerAiSettings} from "./storage/OrganizerAiSettings";

export function Connections({section}:{section:string}) {
  const {call} = useConsole();
  const [ai,setAi] = useState(false);
  return <div className="flex flex-wrap items-center justify-between gap-2">
    <Tabs label="连接管理" value={section} onChange={next => navigate(next)}
      items={[["storage/sources","网盘账号"],["media/servers","媒体与播放"],["storage/drivers","驱动配置"]]} />
    <Button variant="secondary" size="sm" onClick={() => setAi(true)}>AI 接口设置</Button>
    {ai && <OrganizerAiSettings call={call} onClose={() => setAi(false)} />}
  </div>;
}
