# 共享 cloud 账号访问（接续路线第 5 项）

2026-12-08 本地原型增量，尚未发布或切换真实实例。验证记录见[项目状态](status.md)。本批沿用迁移 0001–0032，不改变已保存的账号、凭据、冷却或恢复日志格式。

## 职责与调用链

`vane-cloud` 拥有账号快照、115 用户身份校验、驱动窄端口、凭据刷新状态机、账号 governor 和全局发送闸门。它只依赖 `vane-core` 与通用 `vane-jobs`，不接收 SQL、HTTP 客户端或文件系统句柄。`vane-drivers` 实现无状态网盘 HTTP；`vane-db` 实现凭据和身份存储；server 装配 PostgreSQL 会话锁、加密日志和进程生命周期。

| 调用方 | 实际账号访问 | 共享事实与保护 |
| --- | --- | --- |
| 入库/目录核对/文件复核 | CredentialSource 适配 cloud 编排器，driver 读取 | 同一账号版本、governor 和 HTTP Traffic；固定请求/运行身份不变 |
| 整理预演/只读核验 | cloud UpstreamCalls 的读取通道 | 账号状态、读取配额、读取重试和凭据重放 |
| 整理远端写入/云下载写入 | UpstreamCalls 的 mutation 通道 | 仅确定鉴权拒绝允许一次凭据恢复；未知网络、协议或服务端结果不自动重放 |
| 播放/后台取链/账号资料 | UpstreamCalls 按调用优先级执行 | 共用同一 Token 服务和每账号额度；后台不能占用播放独立在途数 |
| Cookie 事件/扫码与授权 | EventClient/Open115 HTTP 使用同一 Traffic | Cookie 与 OpenAPI 分别持久化；不因 Cookie 失效开放另一身份；事件 429 写同一账号同步冷却 |
| 附属文件下载 | CDN Fetcher 使用同一 Traffic | 受总量和 content 速率约束；客户端收到 302 后的 CDN 流量不经过 Vane |

生产装配只创建一个 governor、Traffic 与刷新状态机；服务克隆共享内部锁、pending 轮换、运行注册表和配额。旧导出路径只重导出同一实现，不创建第二套状态。新增业务不得创建私有刷新器或 governor。

## 窄端口与不变量

`AccountDirectory` 返回由 `AccountFacts` 构造的只读 `AccountInfo`；账号 ID、状态、driver 类型、限额及冷却均使用现有受检类型。Token 服务拒绝目录返回的账号 ID 与请求账号不一致。115 用户身份由 `UserIdentity` 校验，保留原 1–32 位十进制字符串契约与精确比较；不经过浮点数、路径或昵称推断。重新授权和数据库身份还原复用同一规则，持久绑定仍以当前 token_version 及事务复核为准。

`StorageDriver` 的列表、详情、取链和刷新端口及其结果/错误归属 cloud；Open115 将自己的 wire `path[]` 转成端口实体。`RefreshControl` 提供恢复准入和账号刷新锁，`RefreshLease` 明确释放会话；`RotationJournal` 在收到新凭据后同步保存/校验/移除恢复记录。`PendingPersist` 私有封装并校验原版本；JSON quota codec 与 governor 快照使用同一事实源。

账号状态在初次加载、等待刷新锁后以及每次配额等待完成后、发送操作前复核。等待中停用账号拒绝发送；等待中轮换凭据遇到确定鉴权拒绝时采用已保存赢家，不重复刷新。上游错误码仍按原确定性状态机处理，日志不输出上游原始消息。

刷新按账号互斥与 PostgreSQL 会话锁串行，锁后重读版本。外部刷新不在数据库事务内执行；新凭据保留原 refresh_token 绝对到期时间。CAS 冲突采用已保存赢家；失败先同步加密日志并保留 pending，再有界重试。调用方取消不取消已发出的受管刷新；停止关闭刷新准入并使用统一退出期限。`jobs::RunRegistry` 只管理任务所有权和退出，不判断轮换成功或恢复资格。

## 冷却、取消与恢复

账号 governor 为每次实际尝试返回独立准入所有权，绑定当时的冷却代次。读取重试、鉴权拒绝后的重放均重新消费额度；不确定失败或调用取消只释放自己仍持有的 half-open 探针，已消耗 QPS/QPM/QPH 保留。迟到成功不能关闭后来发生的限流，也不能释放其他请求的新探针。入库列表、附属文件取链、删除复核和 Cookie 事件读取均使用同一所有权规则。

同步在真正收到 429 时立即记录内存冷却与 AIMD 事件，暂停和收尾只保存该事件的剩余期限。本地准入拒绝、取消或已知冷却不会重复计为 429，不再在收尾时再次减半或延长冷却。

[资源策略](resource-admission.md)继续共同约束总量、类别、每账号 QPS、取链 QPM/QPH、双域冷却和播放预留。热更新保留已消耗额度及在途数；重启恢复持久冷却和 AIMD，计数时钟仍按原契约重新开始。取消 HTTP 等待释放 Traffic 票据；已完成副作用及受管刷新由原业务事实表达。

[恢复保护](recovery-admission.md)先于旧 Token 刷新和 pending 重放。保护中可以使用仍有效的存储凭据读取，过期时拒绝刷新；显式 `recover_pending` 返回准入拒绝，不能将跳过日志误报为成功。日志原件、pending 数量和数据库版本保留；未决凭据恢复日志仍阻断开放，没有新增自动修复或一键确认成功。

本批不扩大网盘写开关、不自动重放未知整理写入、不改变本地受管文件保护。430004 与成功空 data 仍为 Unknown，自动 unlink 继续关闭。多 core 的分布式 QPS、Missing 协议、NAS 容量与长稳继续按[暂缓项](prototype-architecture-redesign.md#102-暂缓项与整体完成条件)单列。
