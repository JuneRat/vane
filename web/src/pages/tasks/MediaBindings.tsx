import { confirmAction } from "../../components/ui/ConfirmDialog";
import { mappedRoots } from "../../lib/mappedRoots";
import { Select, Switch } from "../../components/ui/FormControls";
import { href } from "../../lib/router";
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

// GET also returns task_id. Writes take the task only from the URL.
function bindingInput({ media_server_id, library_id }: Binding): Binding {
  return { media_server_id, library_id };
}

export function MediaBindings({
  task,
  servers,
  call,
  act: after,
}: { task: Task; servers: Server[] } & Props) {
  const endpoint = `${base}/sync-tasks/${task.id}/servers`;
  const query = usePollingQuery<Binding[]>(call, endpoint);
  const { error } = query;
  const draft = useDraftForm(query.data ?? null),
    bindings = draft.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));

  return (
    <Card
      title="媒体库绑定"
      description="绑定后自动刷新媒体库，并可配置预热。解除绑定不影响已有 STRM 播放。"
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
          description="仅生成 STRM 无需配置。需要自动刷库时添加 Emby 或 Jellyfin，然后选择目标库。"
          action={
            <ButtonLink variant="primary" size="sm" href={href("media/servers/new", { task_id: task.id })}>
              添加媒体服务器
            </ButtonLink>
          }
        />
      ) : !bindings ? (
        <p className="py-4 text-xs text-muted">正在读取绑定关系…</p>
      ) : (
        <div className="space-y-3">
          <ButtonLink size="sm" variant="ghost" href={href("media/servers/new", {task_id:task.id})}>添加媒体服务器</ButtonLink>
          <BindingFields localRoot={task.local_root} servers={servers} bindings={bindings} onChange={draft.set} call={call} />

          {!draft.dirty && bindings.map(b => {
            const server = servers.find(s => s.id === b.media_server_id);
            if (!server?.enabled || !b.library_id || !task.enabled) return null;
            return <div key={server.id} className="space-y-2 text-xs text-muted">
              <p className="wrap-anywhere">输出目录 {task.local_root} → {server.name} · 库 ID {b.library_id}。可稍后处理，不会重扫网盘或重写 STRM。</p>
              {server.server_kind === "JELLYFIN" && <p>空库可能需要在 Jellyfin 手动扫描。刷新受理后请到目标库确认收录。</p>}
              <Button type="button" size="sm" variant="secondary" disabled={busy} onClick={async () => {
                if (await confirmAction("刷新 " + server.name + " 的目标库 " + b.library_id + "？将通知该库扫描，范围可能大于输出目录 " + task.local_root + "。")) {
                  void act(async () => { await call(`${base}/sync-tasks/${task.id}/media-refresh`, "POST", bindingInput(b)); }, "已提交刷新，请在媒体刷新状态中查看结果");
                }
              }}>刷新目标媒体库 · {server.name}</Button>
            </div>;
          })}
          <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
            <span className="text-xs text-muted">
              {draft.dirty ? "有未保存的绑定更改" : `已绑定 ${bindings.length} 个媒体服务器`}
            </span>
            <Button
              loading={busy}
              disabled={!draft.dirty || bindings.some(b => b.library_id === "")}
              onClick={() =>
                void act(async () => {
                  const saved = await call<Binding[]>(endpoint, "PUT", bindings.map(bindingInput));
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

export function BindingFields({ servers, bindings, onChange, call, localRoot }: {
  localRoot: string;
  servers: Server[];
  bindings: Binding[];
  onChange: (next: Binding[]) => void;
  call: Call;
}) {
  return <div className="space-y-2">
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
              onChange(
                b
                  ? bindings.filter((x) => x !== b)
                  : [
                      ...bindings,
                      { media_server_id: s.id, library_id: "" },
                    ],
              )
            }
            label={
              <span className="inline-flex items-center gap-2">
                <span className="wrap-anywhere">{s.name}</span>
                {!s.enabled && <Badge tone="warn">已停用</Badge>}
              </span>
            }
          />
          {b && <LibraryPicker server={s} binding={b} call={call} localRoot={localRoot.trim()}
            onSelect={library_id => onChange(bindings.map(x => x === b ? {...x, library_id} : x))} />}
        </div>
      );
    })}
  </div>;
}

function LibraryPicker({ server, binding, call, localRoot, onSelect }: {
  server: Server;
  binding: Binding;
  call: Call;
  localRoot: string;
  onSelect: (id: string | null) => void;
}) {
  const query = usePollingQuery<Library[]>(call, server.enabled
    ? `${base}/media-servers/${server.id}/libraries` : null);
  const paths = localRoot ? mappedRoots(server, localRoot) : [];
  const candidates = query.error ? [] : query.data?.flatMap(l => {
    const matches = l.locations?.filter(root => {
      if (root.startsWith("//") || !root.startsWith("/") || /[\\?#]|[\x00-\x1f]/.test(root)) return false;
      const clean = root.replace(/\/+$/, "");
      return paths.some(path => path.startsWith("/") && !/(^|\/)\.{1,2}(\/|$)|\/\//.test(path)
        && (path === clean || path.startsWith(clean + "/")));
    });
    return matches?.length && /^[a-zA-Z0-9_-]{1,128}$/.test(l.id) ? [{ ...l, matches }] : [];
  }) ?? [];
  const missing = binding.library_id && !query.data?.some(l => l.id === binding.library_id);
  return <div className="space-y-2 border-t border-line/70 pt-2.5">
    <div className="flex flex-wrap items-center gap-2 sm:flex-nowrap">
      <Select className="min-w-0 flex-1" aria-label={"绑定媒体库 " + server.name}
        value={binding.library_id ?? ""} onChange={e => onSelect(e.target.value)}>
        <option disabled value="">{binding.library_id === null ? "原绑定为整个服务器" : "请选择目标媒体库"}</option>
        {missing && <option value={binding.library_id!}>保留原绑定（{binding.library_id}）</option>}
        {query.data?.map(l => <option key={l.id} value={l.id}>{l.name}</option>)}
      </Select>
      {server.enabled && <Button type="button" size="sm" variant="secondary" loading={query.loading}
        onClick={() => void query.reload()}>
        <RefreshCw size={12} />{query.error ? "重新读取" : "读取媒体库"}
      </Button>}
    </div>
    {!server.enabled ? <p className="text-xs text-muted">服务器已停用，暂不读取媒体库。</p>
      : query.error ? <p role="alert" className="text-xs text-warn">读取失败，请检查服务器连接和 API Key 后重试。当前选择已保留。</p>
      : query.loading ? <p role="status" className="text-xs text-muted">正在读取媒体库…</p>
      : missing ? <p className="text-xs text-warn">返回列表中找不到原媒体库，请检查权限或重新选择。</p>
      : query.data?.length === 0 && <p className="text-xs text-muted">未发现可见媒体库，请先在媒体服务器建库并检查权限。</p>}
    {!query.loading && !query.error && query.data && localRoot && <div className="space-y-1 text-xs">
      <p>{candidates.length === 1 ? "推荐媒体库，请确认" : candidates.length ? "多个库覆盖此目录，请选择" : "没有可靠的路径匹配，请检查挂载或手动选择。也可以关闭绑定，仅生成 STRM。"}</p>
      {candidates.map(l => <Button key={l.id} type="button" size="sm" variant="secondary"
        disabled={binding.library_id === l.id} onClick={() => onSelect(l.id)}>
        {binding.library_id === l.id ? "已选" : "选择"} {l.name} · {l.matches.join("、")}
      </Button>)}
    </div>}
    {localRoot && <p className="text-xs wrap-anywhere">
      {paths.length ? "请核对 " + server.name + " 中的挂载目录 " + paths.join(" 或 ")
        : server.name + " 的路径映射未覆盖输出目录，请核对两端挂载路径。"}{" "}
      <a href={href("media/servers/" + server.id)}>查看路径映射</a>
    </p>}
  </div>;
}
