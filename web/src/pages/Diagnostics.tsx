import { Button } from "../components/ui/Button";
import { Select, Input, Field, FieldGrid } from "../components/ui/FormControls";
import { Badge } from "../components/ui/Badge";
import type { DiagnosticSample, DiagnosticReport } from "../api";
import { useEffect, useRef, useState } from "react";
import {
  base,
  date,
  type Binding,
  type Call,
  type Server,
  type Task,
} from "../api/index";
import { parseRoute } from "../lib/router";
import { diagnosticTones } from "../lib/labels";

const statuses = { PASS: "通过", FAIL: "失败", WARN: "待确认", SKIP: "未验证" };

export function Diagnostics({
  call,
  tasks,
  servers,
}: {
  call: Call;
  tasks: Task[];
  servers: Server[];
}) {
  const [selected, setSelected] = useState(() => parseRoute().query.get("task_id") || tasks[0]?.id || "");
  const preferredServerId = parseRoute().query.get("media_server_id") || "";
  const task = tasks.find((t) => t.id === selected);
  return (
    <section
      className="min-w-0 rounded-xl border border-line bg-surface p-4 shadow-panel md:p-[22px]"
      aria-label="部署自检"
    >
      <h2 className="text-lg font-semibold">部署自检</h2>
      <p className="my-2.5 wrap-anywhere text-muted">
        选择一个任务，逐项检查挂载、媒体库和直链播放。检查会创建并清理一个临时文件，可能消耗少量网盘取链配额。
      </p>
      <Field>
        自检任务
        <Select aria-label="自检任务" value={selected} onChange={(e) => setSelected(e.target.value)}>
          <option value="">选择任务</option>
          {selected && !task && <option value={selected}>任务已删除或当前不可见</option>}
          {tasks.map((t) => (
            <option key={t.id} value={t.id}>
              {t.name}
            </option>
          ))}
        </Select>
      </Field>
      {task ? (
        <DiagnosticForm
          key={task.id}
          task={task}
          call={call}
          servers={servers}
          preferredServerId={preferredServerId}
        />
      ) : (
        <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
          先创建或选择一个同步任务。
        </p>
      )}
    </section>
  );
}
function DiagnosticForm({
  call,
  task,
  servers,
  preferredServerId,
}: {
  call: Call;
  task: Task;
  servers: Server[];
  preferredServerId: string;
}) {
  const [server, setServer] = useState("");
  const [samples, setSamples] = useState<DiagnosticSample[]>([]);
  const [bindings, setBindings] = useState<Binding[] | null>(null);
  const [sample, setSample] = useState("");
  const [itemId, setItemId] = useState("");
  const [proxyBase, setProxyBase] = useState("");
  const [userToken, setUserToken] = useState("");
  const [playback, setPlayback] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [report, setReport] = useState<DiagnosticReport | null>(null);
  const [bindingWarning, setBindingWarning] = useState("");
  const generation = useRef(0);
  useEffect(() => {
    const requests = generation;
    const seq = ++requests.current;
    void Promise.all([
      call<DiagnosticSample[]>(
        base + "/sync-tasks/" + task.id + "/diagnostic-samples",
      ),
      call<Binding[]>(base + "/sync-tasks/" + task.id + "/servers"),
    ])
      .then(([files, bindings]) => {
        if (generation.current !== seq) return;
        setSamples(files);
        setBindings(bindings);
        setSample(files[0]?.id || "");
        const requestedBound = bindings.some((b) => b.media_server_id === preferredServerId);
        setServer(preferredServerId ? requestedBound ? preferredServerId : "" : bindings[0]?.media_server_id || "");
        setBindingWarning(preferredServerId && !requestedBound ? "播放请求关联的媒体服务器未绑定该任务，请先核对绑定并选择要检查的媒体服务器。" : "");
      })
      .catch((e) => {
        if (generation.current === seq) setError(String(e));
      })
      .finally(() => {
        if (generation.current === seq) setLoading(false);
      });
    return () => {
      ++requests.current;
    };
  }, [call, task.id, preferredServerId]);
  async function run() {
    const seq = ++generation.current;
    setBusy(true);
    setReport(null);
    setError("");
    const credentials = playback
      ? {
          proxy_base: proxyBase.trim().replace(/\/$/, ""),
          user_token: userToken,
        }
      : undefined;
    setUserToken("");
    try {
      const result = await call<DiagnosticReport>(
        base + "/sync-tasks/" + task.id + "/diagnostics",
        "POST",
        {
          media_server_id: server,
          sample_id: sample || undefined,
          item_id: itemId.trim() || undefined,
          playback: credentials,
        },
      );
      if (generation.current === seq) setReport(result);
    } catch (e) {
      if (generation.current === seq) setError(String(e));
    } finally {
      if (generation.current === seq) setBusy(false);
    }
  }
  const valid = servers.some((s) => s.id === server);
  return (
    <>
      {bindingWarning && <p role="status" className="my-3 text-sm text-warn">{bindingWarning}</p>}
      <form
        className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
        autoComplete="off"
        onChange={() => setReport(null)}
        onSubmit={(e) => {
          e.preventDefault();
          void run();
        }}
      >
        <fieldset
          className="m-0 min-w-0 border-0 p-0"
          disabled={loading || busy}
        >
          <FieldGrid>
            <Field>
              自检媒体服务器
              <Select
                aria-label="自检媒体服务器"
                required
                value={server}
                onChange={(e) => setServer(e.target.value)}
              >
                <option value="">选择媒体服务器</option>
                {server && !valid && (
                  <option value={server}>媒体服务器已删除</option>
                )}
                {servers.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                    {bindings === null ? "（绑定状态未知）" : bindings.some((binding) => binding.media_server_id === s.id) ? "（已绑定）" : "（未绑定）"}
                    {s.enabled ? "" : "（已停用）"}
                  </option>
                ))}
              </Select>
            </Field>
            <Field>
              验证样本
              <Select
                value={sample}
                onChange={(e) => setSample(e.target.value)}
              >
                <option value="">自动选择已有样本</option>
                {samples.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.path}
                  </option>
                ))}
              </Select>
              <small className="block font-normal wrap-anywhere text-xs text-muted">
                列出最近入库的 30 个活跃视频。没有样本时仍可检查基础配置。
              </small>
            </Field>
          </FieldGrid>
          <details className="my-3.5">
            <summary className="cursor-pointer py-2 font-semibold text-ink focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent">
              播放验证与样本定位
            </summary>
            <Field>
              媒体条目 ID（可选）
              <Input
                value={itemId}
                maxLength={128}
                onChange={(e) => setItemId(e.target.value)}
                placeholder="自动搜索找不到样本时填写"
              />
            </Field>
            <Field inline>
              <Input
                type="checkbox"
                checked={playback}
                onChange={(e) => {
                  setPlayback(e.target.checked);
                  setUserToken("");
                }}
              />
              验证用户播放 302
            </Field>
            {playback && (
              <FieldGrid>
                <Field>
                  实际代理地址
                  <Input
                    required
                    type="url"
                    value={proxyBase}
                    onChange={(e) => setProxyBase(e.target.value)}
                    placeholder="https://emby.example.com"
                  />
                </Field>
                <Field>
                  媒体用户令牌（临时）
                  <Input
                    required
                    type="password"
                    autoComplete="off"
                    maxLength={4096}
                    value={userToken}
                    onChange={(e) => setUserToken(e.target.value)}
                  />
                  <small className="block font-normal wrap-anywhere text-xs text-muted">
                    使用可访问该样本的 Emby / Jellyfin
                    用户令牌。提交后清空，不保存到服务器或浏览器存储。
                  </small>
                </Field>
              </FieldGrid>
            )}
          </details>
          <p className="my-2.5 wrap-anywhere text-muted">
            网络请求从 Vane core 发起。302 通过后，仍需在实际播放设备确认网络和
            CDN 可达性。
          </p>
          <Button type="submit" disabled={!valid}>
            {busy ? "正在逐项检查…" : loading ? "正在读取配置…" : "运行自检"}
          </Button>
        </fieldset>
      </form>
      {busy && (
        <p className="my-2.5 wrap-anywhere text-muted" role="status">
          正在检查挂载、媒体库和播放链路，每项网络检查最多等待 10 秒。
        </p>
      )}
      {error && (
        <p
          role="alert"
          className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
        >
          自检未完成：{error}
        </p>
      )}
      {report && (
        <div aria-label="自检结果">
          <h3 className="my-3 text-[15px] font-semibold">自检结果</h3>
          <p className="my-2.5 wrap-anywhere text-muted">
            检查时间：{date(report.checked_at)} ·{" "}
            {report.checks.filter((c) => c.status === "PASS").length} 项通过，
            {report.checks.filter((c) => c.status === "FAIL").length} 项失败，
            {
              report.checks.filter(
                (c) => c.status === "WARN" || c.status === "SKIP",
              ).length
            }{" "}
            项待确认或未验证
          </p>
          <ol className="list-none p-0">
            {report.checks.map((c) => (
              <li
                key={c.id}
                className={
                  "border-t border-line py-[18px] " +
                  (c.status === "FAIL" ? "text-danger" : "")
                }
              >
                <div className="flex justify-between gap-3">
                  <strong>{c.title}</strong>
                  <Badge tone={diagnosticTones[c.status]}>
                    {statuses[c.status]}
                  </Badge>
                </div>
                <p className="my-2.5 wrap-anywhere text-muted">{c.detail}</p>
                {c.advice && (
                  <small className="block font-normal wrap-anywhere text-xs text-muted">
                    {c.advice}
                  </small>
                )}
              </li>
            ))}
          </ol>
        </div>
      )}
    </>
  );
}
