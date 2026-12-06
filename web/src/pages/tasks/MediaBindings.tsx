import { Select, Switch } from "../../components/ui/FormControls";
import { useState } from "react";
import type { Task, Server, Binding, Library } from "../../api";
import { base, type Action, type Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { Button, ButtonLink } from "../../components/ui/Button";
import { EmptyState } from "../../components/ui/EmptyState";
import { PlayCircle, RefreshCw } from "lucide-react";

type Props = { call: Call; act: Action; onCreated?: () => void };

export function MediaBindings({
  task,
  servers,
  call,
  act: after,
}: { task: Task; servers: Server[] } & Props) {
  const [catalog, setCatalog] = useState<Record<string, Library[]>>({});
  const endpoint = `${base}/sync-tasks/${task.id}/servers`;
  const query = usePollingQuery<Binding[]>(call, endpoint);
  const { error } = query;
  const draft = useDraftForm(query.data ?? null),
    bindings = draft.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));

  return (
    <Card
      title="媒体库绑定"
      description="入库完成后自动触发已绑定 Emby / Jellyfin 媒体库刷新，并限定该服务器的直链播放范围"
    >
      {error && (
        <p className="mb-3 rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn" role="alert">
          {error}
        </p>
      )}
      {!servers.length ? (
        <EmptyState
          icon={PlayCircle}
          title="尚未配置媒体服务器"
          description="请先添加一个 Emby 或 Jellyfin 实例，再回到此处绑定。"
          action={
            <ButtonLink variant="primary" size="sm" href="#/media/servers/new">
              添加媒体服务器
            </ButtonLink>
          }
        />
      ) : !bindings ? (
        <p className="py-4 text-xs text-muted">正在读取绑定关系…</p>
      ) : (
        <div className="space-y-3">
          {servers.map((s) => {
            const b = bindings.find((x) => x.media_server_id === s.id);
            return (
              <div
                className={`space-y-3 rounded-xl border p-3.5 transition-colors ${
                  b ? "border-accent-line bg-accent-soft/25" : "border-line bg-subtle/25"
                }`}
                key={s.id}
              >
                <Switch
                  checked={!!b}
                  onChange={() =>
                    draft.set(
                      b
                        ? bindings.filter((x) => x !== b)
                        : [
                            ...bindings,
                            { media_server_id: s.id, library_id: null },
                          ],
                    )
                  }
                  label={
                    <span className="inline-flex items-center gap-2">
                      <span>{s.name}</span>
                      <Badge tone="neutral">{s.server_kind}</Badge>
                    </span>
                  }
                  description={<span className="font-mono text-[11px]">{s.upstream_url}</span>}
                />
                {b && (
                  <div className="flex flex-wrap items-center gap-2 border-t border-line/70 pt-2.5 sm:flex-nowrap">
                    <Select
                      className="flex-1"
                      aria-label={"绑定媒体库 " + s.name}
                      value={b.library_id || ""}
                      onChange={(e) =>
                        draft.set(
                          bindings.map((x) =>
                            x === b
                              ? { ...x, library_id: e.target.value || null }
                              : x,
                          ),
                        )
                      }
                    >
                      <option value="">整个服务器（全库刷新）</option>
                      {b.library_id &&
                        !catalog[s.id]?.some((x) => x.id === b.library_id) && (
                          <option value={b.library_id}>{b.library_id}</option>
                        )}
                      {catalog[s.id]?.map((l) => (
                        <option key={l.id} value={l.id}>
                          {l.name}
                        </option>
                      ))}
                    </Select>
                    <ReadLibraries
                      call={call}
                      serverId={s.id}
                      onRead={(list) =>
                        setCatalog((v) => ({ ...v, [s.id]: list }))
                      }
                    />
                  </div>
                )}
              </div>
            );
          })}

          <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
            <span className="text-xs text-muted">
              {draft.dirty ? "有未保存的绑定更改" : `已绑定 ${bindings.length} 个媒体服务器`}
            </span>
            <Button
              loading={busy}
              disabled={!draft.dirty}
              onClick={() =>
                void act(async () => {
                  const saved = await call<Binding[]>(endpoint, "PUT", bindings);
                  draft.reset(saved);
                  await query.reload();
                }, "媒体库绑定已保存")
              }
            >
              保存绑定
            </Button>
          </div>
        </div>
      )}
    </Card>
  );
}

function ReadLibraries({
  call,
  serverId,
  onRead,
}: {
  call: Call;
  serverId: string;
  onRead: (list: Library[]) => void;
}) {
  const { act, busy } = useAsyncAction(async () => {});
  return (
    <Button
      variant="secondary"
      size="sm"
      type="button"
      loading={busy}
      onClick={() =>
        void act(async () => {
          onRead(
            await call<Library[]>(
              `${base}/media-servers/${serverId}/libraries`,
            ),
          );
        }, "媒体库列表已读取")
      }
    >
      <RefreshCw size={12} />
      读取媒体库
    </Button>
  );
}
