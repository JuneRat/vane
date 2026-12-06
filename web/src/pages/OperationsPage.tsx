import { DataList } from "../components/ui/DataList";
import { Button } from "../components/ui/Button";
import { Select, Input, FieldGrid, Field } from "../components/ui/FormControls";
import { useState } from "react";
import { client, type Task, type Server, type ProxyNode } from "../api";
import { useConsole, usePageAction } from "../lib/console";
import { usePollingQuery } from "../hooks/usePollingQuery";
import { date, duration } from "../lib/format";
import { navigate, useRoute } from "../lib/router";
import { Tabs } from "../components/ui/Tabs";
import { Card } from "../components/ui/Card";
import { Diagnostics } from "./Diagnostics";
import { confirmAction } from "../components/ui/ConfirmDialog";
export function OperationsPage() {
  const { call, seconds, overview } = useConsole();
  const route = useRoute();
  const tab = ["diagnostics", "webhook", "nodes", "reference"].includes(route.id || "") ? route.id! : "diagnostics";
  const tasks = usePollingQuery<Task[]>(call, "/api/v1/sync-tasks"),
    servers = usePollingQuery<Server[]>(
      call,
      tab === "diagnostics" ? "/api/v1/media-servers" : null,
    ),
    nodes = usePollingQuery<ProxyNode[]>(
      call,
      tab === "nodes" ? "/api/v1/nodes" : null,
      seconds,
    );
  return (
    <>
      <Tabs
        items={[
          ["diagnostics", "部署自检"],
          ["webhook", "定点入库联调"],
          ["nodes", "服务与代理节点"],
          ["reference", "环境变量与备份参考"],
        ]}
        value={tab}
        onChange={(next) => navigate(`operations/${next}`, Object.fromEntries(route.query))}
      />
      {tab === "diagnostics" ? (
        tasks.data && servers.data ? (
          <Diagnostics key={route.query.toString()} call={call} tasks={tasks.data} servers={servers.data} />
        ) : (
          <p className="my-2.5 wrap-anywhere text-muted">正在读取配置…</p>
        )
      ) : tab === "webhook" ? (
        <WebhookForm key={route.query.toString()} tasks={tasks.data || []} reload={tasks.reload} />
      ) : tab === "nodes" ? (
        <>
          <Card title="服务信息">
            <DataList
              items={[
                ["版本", overview?.health.version || "—"],
                [
                  "服务状态",
                  overview?.health.status === "ok"
                    ? "在线"
                    : overview?.health.status,
                ],
                ["数据库", overview?.health.database],
                ["运行时长", duration(overview?.health.uptime_secs)],
              ]}
            />
          </Card>
          <Card title="代理节点">
            <p className="my-2.5 wrap-anywhere text-muted">
              最近 90 秒内成功获取路由快照的 proxy。单体部署时可为空。
            </p>
            {nodes.error && (
              <p className="my-2.5 wrap-anywhere text-muted" role="alert">
                节点数据可能过期：{nodes.error}
              </p>
            )}
            {nodes.data?.map((n) => (
              <div
                key={n.node_id}
                className="flex min-w-0 flex-wrap items-center gap-2.5 border-b border-line py-[18px] text-ink hover:text-accent hover:no-underline last:border-b-0 md:gap-[18px]"
              >
                <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                  {n.node_id}
                </code>
                <span className="text-xs">{date(n.last_seen_at)}</span>
                <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                  {n.snapshot_etag}
                </code>
              </div>
            ))}
            {!nodes.data?.length && (
              <p className="my-2.5 wrap-anywhere px-3 py-6 text-center text-sm text-muted">
                当前没有已登记的活跃代理节点。
              </p>
            )}
          </Card>
        </>
      ) : (
        <Reference />
      )}
    </>
  );
}
function WebhookForm({ tasks, reload }: { tasks: Task[]; reload: () => Promise<void> }) {
  const { signal } = useConsole();
  const { act } = usePageAction(reload);
  const [task, setTask] = useState(""),
    [path, setPath] = useState(""),
    [secret, setSecret] = useState(""),
    [busy, setBusy] = useState(false);
  return (
    <Card title="测试定点入库">
      <p className="my-2.5 wrap-anywhere text-muted">
        选择任务后输入相对目录，或直接输入绝对远端路径。
      </p>
      <form
        className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px]"
        onSubmit={async (e) => {
          e.preventDefault();
          const selected = tasks.find((t) => t.id === task);
          if (
            selected &&
            !selected.enabled &&
            !(await confirmAction("任务已停用，仍要触发一次定点入库？"))
          )
            return;
          const credential = secret;
          setSecret("");
          setBusy(true);
          void act(async () => {
            try {
              const result = await client(credential, signal)<{
                run_id: string;
                task_id: string;
                status: string;
              }>("/api/v1/sync/trigger-path", "POST", {
                ...(task ? { task_id: task } : {}),
                path,
                ...(selected && !selected.enabled ? { force: true } : {}),
              });
              navigate("runs", {
                task_id: result.task_id,
                run_id: result.run_id,
              });
              if (result.status === "resumed_paused_run")
                return "已优先续扫原运行，请在完成后重新触发目标路径";
            } finally {
              setBusy(false);
            }
          }, "定点请求已受理");
        }}
      >
        <FieldGrid>
          <Field>
            定点任务
            <Select value={task} onChange={(e) => setTask(e.target.value)}>
              <option value="">由绝对路径定位</option>
              {tasks.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.name}
                </option>
              ))}
            </Select>
          </Field>
          <Field>
            远端目录
            <Input
              required
              value={path}
              onChange={(e) => setPath(e.target.value)}
            />
          </Field>
          <Field>
            Webhook Secret
            <Input
              required
              type="password"
              autoComplete="off"
              value={secret}
              onChange={(e) => setSecret(e.target.value)}
            />
          </Field>
        </FieldGrid>
        <Button disabled={busy}>触发指定目录</Button>
      </form>
    </Card>
  );
}
function Reference() {
  return (
    <>
      <Card title="部署与运维入口">
        <p className="my-2.5 wrap-anywhere text-muted text-xs">
          通知、播放规则、直链改写与同步历史保留可在全局设置中分别保存。
          保存后，数据库配置覆盖对应的启动配置；关闭通知、空规则和 0 保留限制也会保留覆盖。
        </p>
        <p className="my-2.5 wrap-anywhere text-muted text-xs">
          「恢复静态配置」会删除该组覆盖，使用当前已加载的启动值。
          修改环境变量后重建服务；配置文件中的可热重载策略通过 SIGHUP 更新，数据库覆盖仍然优先生效。
        </p>
        <div className="block max-w-full overflow-x-auto">
          <table className="w-full border-collapse text-left text-xs">
            <thead>
              <tr>
                <th className="border-b border-line p-2.5 text-[11px] font-medium whitespace-nowrap text-muted">
                  事项
                </th>
                <th className="border-b border-line p-2.5 text-[11px] font-medium whitespace-nowrap text-muted">
                  配置或命令
                </th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  日常策略
                </td>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  <a href="#/settings" className="text-accent underline">
                    前往全局设置
                  </a>
                  ，查看配置来源、本机与代理生效状态；通知可保存后发送测试
                </td>
              </tr>
              <tr>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  定点入库密钥
                </td>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                    VANE_WEBHOOK_SECRET
                  </code>
                  ，独立于管理员令牌
                </td>
              </tr>
              <tr>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  内部解析隔离
                </td>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                    VANE_RESOLVER_ISOLATION_MODE=shared|strict
                  </code>
                  ，媒体服务器 Host / CIDR 在媒体服务器页面配置
                </td>
              </tr>
              <tr>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  指标采集
                </td>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                    GET /metrics
                  </code>
                  ，默认使用 Admin Bearer
                </td>
              </tr>
              <tr>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  创建备份
                </td>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  在 Compose 项目目录运行{" "}
                  <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                    ./deploy/backup.py create /你的私有备份目录
                  </code>
                </td>
              </tr>
              <tr>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  隔离恢复演练
                </td>
                <td className="border-b border-line px-2 py-3 align-top first:min-w-[120px] md:px-2.5 md:py-3.5">
                  <code className="font-mono text-xs whitespace-normal wrap-anywhere">
                    ./deploy/backup.py drill /备份包目录 --image vane:local
                  </code>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <p className="my-2.5 wrap-anywhere text-muted text-xs">
          备份包含数据库及相应密钥材料；环境主密钥或口令需独立保管，媒体目录与部署配置需另外备份。
        </p>
      </Card>
    </>
  );
}
