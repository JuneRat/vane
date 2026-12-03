import { Input, Select } from "../../components/ui/FormControls";
import { useEffect, useState } from "react";
import type { Task, Server, Binding, Library } from "../../api";
import { base, type Action, type Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
type Props = { call: Call; act: Action; onCreated?: () => void };
export function MediaBindings({
  task,
  servers,
  call,
  act: after,
}: { task: Task; servers: Server[] } & Props) {
  const [snapshot, setSnapshot] = useState<Binding[] | null>(null),
    [catalog, setCatalog] = useState<Record<string, Library[]>>({}),
    [error, setError] = useState("");
  const endpoint = `${base}/sync-tasks/${task.id}/servers`;
  useEffect(() => {
    let active = true;
    void call<Binding[]>(endpoint)
      .then((v) => {
        if (active) setSnapshot(v);
      })
      .catch((e) => {
        if (active) setError(String(e));
      });
    return () => {
      active = false;
    };
  }, [call, endpoint]);
  const draft = useDraftForm(snapshot),
    bindings = draft.value;
  const { act, busy } = useAsyncAction(() => after(async () => {}, ""));
  return (
    <Card title="媒体库绑定">
      {error && (
        <p className="my-2.5 wrap-anywhere text-muted" role="alert">
          {error}
        </p>
      )}
      {!servers.length ? (
        <p className="my-2.5 wrap-anywhere text-muted">
          尚无媒体服务器。
          <a
            className="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent text-accent hover:underline"
            href="#/servers"
          >
            前往添加媒体服务器
          </a>
        </p>
      ) : !bindings ? (
        <p className="my-2.5 wrap-anywhere text-muted">正在读取绑定…</p>
      ) : (
        <>
          {servers.map((s) => {
            const b = bindings.find((x) => x.media_server_id === s.id);
            return (
              <div
                className="my-3 flex flex-wrap items-start gap-2.5 md:items-center"
                key={s.id}
              >
                <label className="min-w-[130px] flex-1 basis-full md:basis-auto my-3.5 flex flex-row items-center gap-[9px] self-start text-sm font-medium text-muted">
                  <Input
                    type="checkbox"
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
                  />
                  {s.name}
                </label>
                {b && (
                  <>
                    <Select
                      className="max-w-full flex-1 basis-full md:basis-auto"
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
                      <option value="">整个服务器</option>
                      {b.library_id &&
                        !catalog[s.id]?.some((x) => x.id === b.library_id) && (
                          <option>{b.library_id}</option>
                        )}
                      {catalog[s.id]?.map((l) => (
                        <option key={l.id} value={l.id}>
                          {l.name}
                        </option>
                      ))}
                    </Select>
                    <Button
                      variant="secondary"
                      onClick={() =>
                        void after(async () => {
                          const list = await call<Library[]>(
                            `${base}/media-servers/${s.id}/libraries`,
                          );
                          setCatalog((v) => ({ ...v, [s.id]: list }));
                        }, "媒体库已读取")
                      }
                    >
                      读取库
                    </Button>
                  </>
                )}
              </div>
            );
          })}
          <Button
            loading={busy}
            onClick={() =>
              void act(async () => {
                const saved = await call<Binding[]>(endpoint, "PUT", bindings);
                setSnapshot(saved);
                draft.reset(saved);
              }, "绑定已保存")
            }
          >
            保存绑定
          </Button>
        </>
      )}
    </Card>
  );
}
