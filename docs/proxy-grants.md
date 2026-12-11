# Proxy 独立授权（R2）

更新日期：2026-12-12。适用范围：本地原型与迁移 `0024`；本地实例已按明确方案切换，其他实际环境仍按具名部署范围执行。验证结果见[项目状态](status.md)，当前覆盖与双 proxy 进程重启见[本轮核查](validation/proxy-node-restart-2026-12-12.md)，产品隔离目标见[重设计方案](prototype-architecture-redesign.md#7-多-proxy-与内容隔离)。

## 节点身份与管理接口

每个 proxy 有独立 NodeId、随机凭据及显式媒体实例集合。NodeId 为 1–64 个 ASCII 字母、数字、点、横线或下划线。数据库仅保存 BLAKE3 凭据摘要；创建和轮换响应一次性返回明文并设置 `Cache-Control: no-store`。scope 最多 256 个不同实例 ID；空 scope 表示没有内容授权。

| 方法与路径 | body 与结果 |
| --- | --- |
| `GET /api/v1/proxy-grants` | 管理身份；返回 node_id、enabled、generation、server_ids，不返回凭据或摘要 |
| `POST /api/v1/proxy-grants` | `{"node_id":"edge-a","server_ids":["<Emby UUID>"]}`；201 返回一次性 token 和 generation=1 |
| `PUT /api/v1/proxy-grants/{node}` | `{"generation":1,"enabled":true,"server_ids":["<UUID>"]}`；204 替换授权并递增 generation；停用使用 enabled=false |
| `POST /api/v1/proxy-grants/{node}/rotate` | `{"generation":2}`；200 返回新 token 和新 generation；旧 token 立即失效 |

这些接口使用已有管理 Token 或管理会话/CSRF。修改或轮换的 generation 不匹配返回 409，防止两个编辑者相互覆盖。停用保留身份和范围，重新启用仍需当前 generation。节点注册总量上限 1024。

先在 core 创建授权，再在对应 proxy 配置 `VANE_NODE_ID=edge-a`、`VANE_SIDECAR_TOKEN=<该节点 token>` 和 `VANE_CORE_URL=<core 管理入口>`。core 的内部 HTTP 接口使用数据库节点授权，原全局 `VANE_SIDECAR_TOKEN` 不再授予生产内部接口访问权。旧无节点授权的构造器仅保留在离线测试 harness；不用于 App 装配。

## 快照、解析与生效

每个内部请求必须有唯一 `Authorization: Bearer <节点 token>` 和唯一 `X-Vane-Node-Id`。节点名称与凭据必须匹配；伪造其他节点名称、停用或旧凭据返回 401。数据库不可用返回固定 503 错误，不透露数据库或凭据内容。

快照仅包含获准媒体实例及这些实例实际绑定的任务根。快照 ETag 同时覆盖下发内容、节点身份和授权 generation，304 也须重新认证。实例共享必须显式加入多个节点的范围；部署位置、端口和实例管理员 API Key 不产生节点授权。

App 的内部 resolver 默认使用 strict；显式配置 shared 保留为过渡选项。节点快照始终使用 strict 内部 resolver 模式。媒体探测/转码解析必须选择已获准媒体实例及配置的可信媒体来源；无实例的 shared 解析请求拒绝。普通播放仍由 proxy 使用客户端自身 Token 检查媒体条目权限，管理员凭据不作为用户播放凭据。

core 每次取链在进入 resolver 前以及等待上游/缓存之后，都核验当前节点凭据、generation、实例 scope 与实例 enabled 状态。resolver 同时用当前数据库任务绑定和 ACTIVE 文件登记复核内容。删除节点 scope、解绑内容、停用实例和轮换凭据之后，旧快照、路径映射缓存和热 CDN 缓存不能放行新取链；取链等待期间撤销也不会发出刚取到的地址。客户端已经取得的 CDN 地址按上游有效期继续存在。

快照更新沿用单个串行同步器和原路由 revision 检查。节点授权修改在下一次成功轮询后更新可见路由；取链授权在数据库提交后生效。core/数据库故障使新取链受控失败，快照健康仍按原 90 秒有效期判断。恢复后 proxy 必须重新取得有效授权快照才能恢复就绪；真实部署恢复演练尚待执行。

日志和用量上报不能冒用其他 NodeId；用量不能提交未获准实例，播放活跃提示仅接受当前绑定范围内的 ACTIVE 条目。上报不扩大播放权限。

## 数据与过渡边界

`proxy_grants` 保存节点身份、摘要、启用状态和代次；`proxy_grant_servers` 保存节点与媒体实例的多对多授权，外键采用 RESTRICT。授权实体在 core 的节点模块经受检构造，PostgreSQL 适配器不绕过范围与代次不变量。新表初始为空，不自动把旧全局凭据转换为全实例授权。

本批未修改运行配置、真实数据或部署。切换现有 proxy 前必须逐节点签发范围与凭据。备份清单按迁移版本计数两张新表，恢复核验检查范围记录可读性；恢复旧时间点可能使旧凭据重新出现在数据库中，实际接管前仍须按[恢复目标](prototype-architecture-redesign.md#9-生命周期与恢复)核对并轮换。
