import { PlaybackAddress } from "../components/domain/PlaybackAddress";
import { mappedRoots } from "../lib/mappedRoots";
import { formatError } from "../lib/format";
import { Button } from "../components/ui/Button";
import {
  Select,
  Input,
  Field,
  FieldGrid,
  Switch,
} from "../components/ui/FormControls";
import { Badge } from "../components/ui/Badge";
import { Card } from "../components/ui/Card";
import { EmptyState } from "../components/ui/EmptyState";
import type { ManagedFileDetail, DiagnosticSample, DiagnosticReport } from "../api";
import { useEffect, useRef, useState } from "react";
import {
  base,
  date,
  type Binding,
  type Call,
  type Server,
  type Task,
} from "../api/index";
import { href, parseRoute } from "../lib/router";
import { diagnosticStatuses as statuses, diagnosticTones } from "../lib/labels";
import { Download, Play, Stethoscope } from "lucide-react";

// Never export free-form server fields, including titles and task names.
const reportTitles = new Map([
  ["database", "数据库"], ["account", "网盘授权"], ["binding", "媒体服务器绑定"],
  ["filesystem", "输出目录与文件更新"], ["strm", "STRM 文件"], ["media_server", "媒体服务器"],
  ["mapping", "路径映射"], ["routing", "播放路由"], ["resolver", "内部解析"],
  ["playback", "用户播放 302"],
]);

function diagnosticPayload(report: DiagnosticReport) {
  const checked = Date.parse(report.checked_at);
  return {
    schema: "vane-diagnostic-report-v1",
    exported_at: new Date().toISOString(),
    checked_at: Number.isFinite(checked) ? new Date(checked).toISOString() : null,
    checks: report.checks.map(check => ({
      id: reportTitles.has(check.id) ? check.id : "unknown",
      title: reportTitles.get(check.id) ?? "其他检查",
      status: typeof check.status === "string" && Object.hasOwn(statuses, check.status) ? check.status : "UNKNOWN",
    })),
  };
}

function downloadReport(payload: object, filename: string) {
  const blob = new Blob([JSON.stringify(payload, null, 2) + "\n"], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  anchor.style.display = "none";
  document.body.appendChild(anchor);
  anchor.click();
  setTimeout(() => { anchor.remove(); URL.revokeObjectURL(url); }, 0);
}

export function Diagnostics({
  call,
  tasks,
  servers,
}: {
  call: Call;
  tasks: Task[];
  servers: Server[];
}) {
  const [selected, setSelected] = useState(
    () => parseRoute().query.get("task_id") || tasks[0]?.id || "",
  );
  const preferredServerId = parseRoute().query.get("media_server_id") || "";
  const task = tasks.find((t) => t.id === selected);

  return (
    <Card
      title="部署与播放自检"
      description="在所选输出目录用临时样本验证创建、原子替换、冲突还原和清理，再检查路径映射、影片定位与 302 跳转。"
    >
      <div className="space-y-4">
        <Field className="max-w-md">
          <span>选择要检查的同步目录</span>
          <Select
            aria-label="自检同步目录"
            value={selected}
            onChange={(e) => setSelected(e.target.value)}
          >
            <option value="">选择同步目录</option>
            {selected && !task && (
              <option value={selected}>同步目录已删除或当前不可见</option>
            )}
            {tasks.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}
              </option>
            ))}
          </Select>
        </Field>
        {task ? (
          <DiagnosticForm
            key={JSON.stringify([task.id, task.local_root, preferredServerId, parseRoute().query.get("sample_id")])}
            task={task}
            call={call}
            servers={servers}
            preferredServerId={preferredServerId}
          />
        ) : (
          <EmptyState
            icon={Stethoscope}
            title="先创建或选择一个同步目录"
            description="选择同步目录后即可检查本地共享目录写入与 Emby/Jellyfin 302 播放链路。"
          />
        )}
      </div>
    </Card>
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
  const query = parseRoute().query;
  const requested = query.get("task_id") === task.id ? query.get("sample_id") : null;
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
      .then(async ([files, list]) => {
        if (generation.current !== seq) return;
        if (requested && !files.some(f => f.id === requested)) {
          if (!/^[a-zA-Z0-9-]{1,64}$/.test(requested)) throw new Error("影片标识无效");
          const {file} = await call<ManagedFileDetail>(base + "/media-files/" + requested);
          if (file.id !== requested || file.task_id !== task.id || file.status !== "ACTIVE" || file.category !== "VIDEO" || !file.local_rel_path)
            throw new Error("指定影片已不可用或不属于此同步目录，请返回托管文件核对。");
          files = [{id:file.id,path:file.local_rel_path}, ...files];
        }
        if (generation.current !== seq) return;
        setSamples(files);
        setBindings(list);
        setSample(requested || files[0]?.id || "");
        const requestedBound = list.some(
          (b) => b.media_server_id === preferredServerId,
        );
        setServer(
          preferredServerId
            ? requestedBound
              ? preferredServerId
              : ""
            : list[0]?.media_server_id || "",
        );
        setBindingWarning(
          preferredServerId && !requestedBound
            ? "播放请求关联的媒体服务器未绑定该同步目录，请先核对绑定并选择要检查的媒体服务器。"
            : "",
        );
      })
      .catch((e) => {
        if (generation.current === seq) setError(formatError(e));
      })
      .finally(() => {
        if (generation.current === seq) setLoading(false);
      });
    return () => {
      ++requests.current;
    };
  }, [call, task.id, preferredServerId, requested]);

  async function run() {
    const seq = ++generation.current;
    setBusy(true);
    setReport(null);
    setError("");
    const credentials = playback && bound && target?.enabled && sample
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
      if (generation.current === seq) setError(formatError(e));
    } finally {
      if (generation.current === seq) setBusy(false);
    }
  }

  const target = servers.find(s => s.id === server);
  const bound = bindings?.some(b => b.media_server_id === server);
  const valid = bindings !== null && !!target;
  const paths = target ? mappedRoots(target, task.local_root) : [];
  const actions: Record<string, [string, string]> = {
    account: ["检查网盘授权", href("storage/sources/" + task.account_id, {tab:"auth"})],
    binding: ["检查输出与绑定", href("tasks/" + task.id + "/media")],
    filesystem: ["检查同步目录", href("tasks/" + task.id + "/settings")],
    strm: ["检查本地文件", href("activity/files", {task_id:task.id, file:sample})],
    playback: ["查看播放失败记录", href("media/diagnostics", {task_id:task.id,server_id:server})],
  };
  for (const key of ["media_server","mapping","routing","resolver"])
    actions[key] = ["检查媒体服务器配置", href("media/servers/" + server)];

  return (
    <div className="space-y-5">
      {bindingWarning && (
        <p role="status" className="rounded-lg border border-warn-line bg-warn-soft px-3 py-2 text-xs text-warn">
          {bindingWarning}
        </p>
      )}
      <form
        className="space-y-4"
        autoComplete="off"
        onChange={() => setReport(null)}
        onSubmit={(e) => {
          e.preventDefault();
          void run();
        }}
      >
        <fieldset className="m-0 min-w-0 space-y-4 border-0 p-0" disabled={loading || busy}>
          <FieldGrid>
            <Field>
              <span>目标媒体服务器</span>
              <Select
                aria-label="自检媒体服务器"
                required
                value={server}
                onChange={(e) => {
                  setServer(e.target.value);
                  setBindingWarning("");
                  setUserToken("");
                  setProxyBase("");
                  setPlayback(false);
                  setItemId("");
                }}
              >
                <option value="">选择媒体服务器</option>
                {server && !valid && (
                  <option value={server}>媒体服务器已删除</option>
                )}
                {servers.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                    {bindings === null
                      ? ""
                      : bindings.some((b) => b.media_server_id === s.id)
                        ? "（已绑定）"
                        : "（未绑定）"}
                    {s.enabled ? "" : "（已停用）"}
                  </option>
                ))}
              </Select>
            </Field>
            <Field>
              <span>{requested ? "验证样本（包含指定影片）" : "验证样本（最近 30 个活跃视频）"}</span>
              <Select value={sample} onChange={(e) => {
                setSample(e.target.value);
                setPlayback(false);
                setItemId("");
                setUserToken("");
              }}>
                <option value="">自动选择已有样本</option>
                {samples.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.path}
                  </option>
                ))}
              </Select>
            </Field>
          </FieldGrid>

          {bindings && (!bindings.length || bindingWarning || (target && !bound)) &&
            <p className="text-sm text-warn">请先确认同步目录与目标实例的绑定。<a href={actions.binding[1]}>前往输出与绑定</a></p>}
          {target && <div className="space-y-1 rounded-lg bg-subtle p-3 text-xs wrap-anywhere">
            <p>网盘来源 {task.remote_root_path} → Vane 写入 {task.local_root}</p>
            {paths.length === 1 ? <p>{target.name} 预计读取 {paths[0]}，请确认两端挂载同一目录。</p> :
              <p className="text-warn">{paths.length ? "存在多个候选挂载目录" : "没有匹配的挂载目录"} · <a href={actions.mapping[1]}>核对路径映射</a></p>}
            {!samples.length && <p>暂无视频样本。可先检查目录读写，扫描入库后再验证播放。</p>}
          </div>}
          {target && bound && target.enabled && <section aria-label="客户端试播" className="space-y-1 text-sm">
            <div className="flex flex-wrap items-center gap-2">客户端播放地址 · {target.name}
              <PlaybackAddress server={target} peers={servers} />
            </div>
            <p className="text-xs text-secondary">在电视或手机上添加此地址，用原媒体服务器账号登录。使用反向代理或端口映射时请改用实际对外地址。请核对影片、声音和拖动，302 跳转成功仍需实际试播。</p>
          </section>}
          <details className="rounded-xl border border-line bg-subtle/25 p-3.5">
            <summary className="cursor-pointer text-xs font-semibold text-ink">
              进阶：端到端 302 播放模拟与样本条目定位
            </summary>
            <div className="mt-3.5 space-y-3.5">
              <Field className="max-w-md">
                <span>媒体条目 ID（可选）</span>
                <Input
                  value={itemId}
                  maxLength={128}
                  className="font-mono"
                  onChange={(e) => setItemId(e.target.value)}
                  placeholder="自动搜索找不到样本时手动指定"
                />
              </Field>
              <p className="text-xs text-secondary">仅向受信任的 Vane 播放入口发送对应实例的用户令牌。切换服务器后需重新填写。</p>
              <Switch
                disabled={!bound || !target?.enabled || !sample}
                checked={playback}
                onChange={(checked) => {
                  setPlayback(checked);
                  setUserToken("");
                }}
                label="附加模拟用户 302 直链验证"
                description="临时传入可访问该样本的 Emby/Jellyfin 用户令牌，提交后立即清空、不落盘"
              />
              {playback && (
                <FieldGrid>
                  <Field>
                    <span>代理入口地址</span>
                    <Input
                      required
                      type="url"
                      className="font-mono"
                      value={proxyBase}
                      onChange={(e) => setProxyBase(e.target.value)}
                      placeholder="http://10.0.0.60:10033"
                    />
                  </Field>
                  <Field>
                    <span>媒体用户令牌（临时）</span>
                    <Input
                      required
                      type="password"
                      autoComplete="off"
                      maxLength={4096}
                      value={userToken}
                      onChange={(e) => setUserToken(e.target.value)}
                    />
                  </Field>
                </FieldGrid>
              )}
            </div>
          </details>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs text-muted">
              网络检查从 Vane core 发起，单项最长等待 10 秒。
            </span>
            <Button type="submit" disabled={!valid} loading={busy}>
              <Play size={13} />
              {busy ? "正在逐项检查…" : loading ? "读取配置…" : "运行自检"}
            </Button>
          </div>
        </fieldset>
      </form>

      {error && (
        <p role="alert" className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger">
          自检未完成：{error}
        </p>
      )}

      {report && (
        <div aria-label="自检结果" className="space-y-3 border-t border-line pt-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-sm font-semibold text-ink">自检报告</h3>
              <Button type="button" size="sm" variant="secondary" onClick={() => downloadReport(diagnosticPayload(report), "vane-diagnostic.json")}>
                <Download size={13} />
                导出脱敏报告
              </Button>
            </div>
            <div className="flex items-center gap-2 text-xs">
              <Badge tone="good">
                通过 {report.checks.filter((c) => c.status === "PASS").length}
              </Badge>
              <Badge tone="danger">
                失败 {report.checks.filter((c) => c.status === "FAIL").length}
              </Badge>
              <span className="font-mono text-[11px] text-muted">
                {date(report.checked_at)}
              </span>
            </div>
          </div>
          <p className="text-xs text-muted">报告只包含时间、检查项和状态，不包含令牌、Cookie、完整请求或本地绝对路径。自检只能验证到 302 响应，CDN 可达性、缓冲和解码需用实际客户端试播。</p>
          <ol className="divide-y divide-line rounded-xl border border-line">
            {report.checks.map((c) => (
              <li
                key={c.id}
                className="space-y-1 px-4 py-3 text-xs"
              >
                <div className="flex items-center justify-between gap-3">
                  <strong className="text-[13px] font-medium text-ink">
                    {c.title}
                  </strong>
                  <Badge tone={diagnosticTones[c.status]} dot>
                    {statuses[c.status]}
                  </Badge>
                </div>
                <p className="text-secondary wrap-anywhere">{c.detail}</p>
                {(c.status === "FAIL" || c.status === "WARN") && actions[c.id] &&
                  <a href={actions[c.id][1]}>{actions[c.id][0]}</a>}
                {c.advice && (
                  <p className="text-[11px] text-muted wrap-anywhere">
                    建议：{c.advice}
                  </p>
                )}
              </li>
            ))}
          </ol>
          <FirstPlayback report={report} />
        </div>
      )}
    </div>
  );
}

const manualSteps = [
  ["permission", "用户权限", "用目标用户登录，确认能看到并打开样本。"],
  ["client", "客户端实际播放", "经 Vane 入口直放，确认画面、声音和拖动进度。"],
  ["transcode", "转码回源", "降低码率，确认上游显示转码且客户端持续播放。"],
] as const;

const outcomes = {
  pending: "未测 · 尚未核验",
  blocked: "未测 · 前置检查受阻",
  unavailable: "未测 · 缺少设备或权限",
  unsupported: "未测 · 环境不支持",
  passed: "人工确认通过",
  failed: "人工确认失败",
};

function FirstPlayback({ report }: { report: DiagnosticReport }) {
  const [answers, setAnswers] = useState<Record<string, string>>({});
  const redirect = report.checks.find(c => c.id === "playback");
  function exportRecord() {
    const manual = manualSteps.map(([id]) => {
      const choice = answers[id] || "pending";
      const tested = choice === "passed" || choice === "failed";
      return { id, result: tested ? choice : null, reason: tested ? null : choice };
    });
    downloadReport({ ...diagnosticPayload(report), schema: "vane-first-play-v1", manual }, "vane-first-play.json");
  }
  return <section aria-label="首播记录" className="space-y-3 rounded-xl border border-line p-4">
    <h3 className="text-sm font-semibold">首播记录</h3>
    <p className="text-xs text-secondary">自动检查 · 用户直放 302 · {redirect ? statuses[redirect.status] : "未检查"}。
      请用同一服务器与样本分别核验以下项目。记录仅保留在本页，修改自检条件、重新检查或离开前请导出。</p>
    <div className="grid gap-4 lg:grid-cols-3">
      {manualSteps.map(([id, label, hint]) => <Field key={id}>
        <span>{label}</span>
        <Select aria-label={label} value={answers[id] || "pending"}
          onChange={e => setAnswers({ ...answers, [id]: e.target.value })}>
          {Object.entries(outcomes).map(([value, title]) => <option key={value} value={value}>{title}</option>)}
        </Select>
        <span className="text-xs text-muted">{hint}</span>
      </Field>)}
    </div>
    <Button type="button" variant="secondary" size="sm" onClick={exportRecord}><Download size={13}/>导出首播记录</Button>
  </section>;
}
