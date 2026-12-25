import type { Server } from "../../api";
import { Button } from "../ui/Button";
import { toast } from "../ui/Toast";

export function PlaybackAddress({ server, peers }: { server: Server; peers: Server[] }) {
  if (!server.enabled) return <span>此服务器已停用</span>;
  const host = server.route_host || window.location.hostname;
  const shadowed = !server.route_host && peers.some(s => s.enabled && s.route_host?.toLowerCase() === host.toLowerCase());
  const port = server.listen_port;
  const url = !shadowed && port ? `http://${host}:${port}` : null;
  return url ? <>
    <code className="select-all wrap-anywhere">{url}</code>
    <Button size="sm" variant="secondary" type="button" onClick={async () => {
      try { await navigator.clipboard.writeText(url); toast("已复制播放入口"); }
      catch { toast("请选中地址手动复制。", true); }
    }}>复制播放入口</Button>
  </> : <span className="text-muted">{shadowed ? "当前域名已指向其他服务器，请核对播放域名。" : "请使用反向代理对外提供的域名和端口。"}</span>;
}
