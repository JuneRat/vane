import { confirmAction } from "../../components/ui/ConfirmDialog";
import { useState } from "react";
import { useConsole } from "../../lib/console";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Field, Input } from "../../components/ui/FormControls";
import { Button } from "../../components/ui/Button";

type Nas = { resolver_port?: number; managed_videos?: number; ip: string | null; base: string; version: string | null };
const endpoint = "/api/v1/settings/nas";

export function NasSettings() {
  const { call } = useConsole();
  const { data, error, reload } = usePollingQuery<Nas>(call, endpoint);
  const { act, busy } = useAsyncAction(reload);
  const [draft, setDraft] = useState<{ ip: string; port: string; version: string | null } | null>(null);
  const host = window.location.hostname;
  const suggestion = /^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)\d/.test(host) &&
    /^\d+\.\d+\.\d+\.\d+$/.test(host) ? host : "";
  const ip = draft?.ip ?? data?.ip ?? suggestion;
  const savedPort = data?.resolver_port ?? 19799;
  const port = draft?.port ?? String(savedPort);
  const stale = draft && draft.version !== data?.version;
  return <Card title="NAS 地址" description="填写 Jellyfin 或 Emby 能访问的 NAS 局域网 IPv4 地址。保存后新生成的 STRM 会使用这个地址。">
    {error && <p role="alert">{error}</p>}
    {data && <form className="space-y-4" onSubmit={event => {
      event.preventDefault();
      if (stale || !ip.trim()) return;
      void act(async () => {
        const count = data.managed_videos || 0;
        if (count && !await confirmAction(`已有 ${count} 条受管视频记录。新地址仅用于后续生成的 STRM，旧地址不可达时已有影片可能无法播放。请核对内部解析 Host 并重新扫描。`, {ackLabel:"我了解旧 STRM 不会自动更新，确认变更地址。"})) return "";
        await call(endpoint, "PUT", { ip: ip.trim(), resolver_port: Number(port), version: data.version, ...(count ? {confirmed_videos:count} : {}) });
        setDraft(null);
      }, "NAS 地址已保存");
    }}>
      <Field>
        <span>NAS IP</span>
        <Input required value={ip} placeholder="192.168.1.100" disabled={busy}
          onChange={e => setDraft({ip: e.target.value, port, version: draft ? draft.version : data.version})} />
      </Field>
      <Field>
        <span>STRM 解析端口</span>
        <Input type="number" min={1} max={65535} required value={port} disabled={busy}
          onChange={e => setDraft({ip, port: e.target.value, version: draft ? draft.version : data.version})} />
      </Field>
      <p className="text-sm text-muted">默认复用管理端口 19799；若自定义了宿主映射（如 39799:19799）或单独启用了解析端口，请填实际宿主端口。保存不会修改 Docker 配置。</p>
      <p className="text-sm text-secondary wrap-anywhere">当前解析地址 {data.base}</p>
      <p className="text-sm text-muted">已有 STRM 不会自动改写。修改地址后请核对媒体服务器的内部解析 Host。</p>
      {stale && <p role="alert">地址已更新，当前草稿无法直接保存。
        <Button type="button" variant="secondary" disabled={busy || !!error} onClick={() => setDraft(null)}>
          放弃草稿并使用最新地址
        </Button>
      </p>}
      <Button type="submit" disabled={busy || !!stale || !ip.trim() || !port || (ip.trim() === data.ip && Number(port) === savedPort)}>保存 NAS 地址</Button>
    </form>}
  </Card>;
}
