import { useEffect, useState } from "react";
import { base, date, type Call, type Data, type ProxyNode, type Task, type Server } from "./api";

import { Diagnostics } from "./diagnostics";

export function Operations({ call, revision, health, tasks, servers }: {
  call: Call; revision: number; health: Data["health"]; tasks: Task[]; servers: Server[];
}) {
  const [nodes, setNodes] = useState<ProxyNode[]>([]);
  const [error, setError] = useState("");
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    let active = true;
    void call<ProxyNode[]>(base + "/nodes").then((value) => {
      if (active) { setNodes(value); setError(""); setLoaded(true); }
    }).catch((e) => { if (active) setError(String(e)); });
    return () => { active = false; };
  }, [call, revision]);
  return <>
    <Diagnostics call={call} tasks={tasks} servers={servers} />
    <section className="panel">
      <h2>服务信息</h2>
      <dl className="facts">
        <div><dt>版本</dt><dd>{health.version || "—"}</dd></div>
        <div><dt>服务状态</dt><dd>{health.status === "ok" ? "在线" : health.status}</dd></div>
        <div><dt>数据库</dt><dd>{health.database || "—"}</dd></div>
      </dl>
    </section>
    <section className="panel" aria-label="代理节点">
      <h2>代理节点</h2>
      <p>显示最近 90 秒内向当前 core 成功获取路由快照的 proxy。单体部署没有独立 proxy 时列表为空。</p>
      {error && <p role="alert" className="alert">节点刷新失败，列表可能已过期：{error}</p>}
      {!loaded && !error && <p>正在读取节点…</p>}
      {loaded && <div className="table"><table>
        <thead><tr><th>节点</th><th>最近心跳</th><th>路由快照</th></tr></thead>
        <tbody>{nodes.map((n) => <tr key={n.node_id}><td><code>{n.node_id}</code></td><td>{date(n.last_seen_at)}</td><td><code>{n.snapshot_etag}</code></td></tr>)}</tbody>
      </table>{!nodes.length && <p className="empty">当前没有已登记的活跃代理节点。</p>}</div>}
    </section>
    <section className="panel">
      <h2>部署与运维入口</h2>
      <p>以下配置由部署环境管理。修改环境变量后重建服务；配置文件中的可热重载策略可通过 SIGHUP 更新。</p>
      <div className="table"><table><thead><tr><th>事项</th><th>配置或命令</th></tr></thead><tbody>
        <tr><td>告警接收地址</td><td><code>VANE_ALERT_WEBHOOK_URL</code>，留空关闭</td></tr>
        <tr><td>定点入库密钥</td><td><code>VANE_WEBHOOK_SECRET</code>，独立于管理员令牌</td></tr>
        <tr><td>内部解析隔离</td><td><code>VANE_RESOLVER_ISOLATION_MODE=shared|strict</code>，实例 Host / CIDR 在媒体服务器页面配置</td></tr>
        <tr><td>指标采集</td><td><code>GET /metrics</code>，默认使用 Admin Bearer</td></tr>
        <tr><td>创建备份</td><td>在 Compose 项目目录运行 <code>./deploy/backup.py create /你的私有备份目录</code></td></tr>
        <tr><td>隔离恢复演练</td><td><code>./deploy/backup.py drill /备份包目录 --image vane:local</code></td></tr>
      </tbody></table></div>
      <p>备份包含数据库及相应密钥材料；环境主密钥或口令需独立保管，媒体目录与部署配置需另外备份。</p>
    </section>
  </>;
}
