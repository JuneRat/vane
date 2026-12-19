# 审计修复日志

## 2026-12-19 Phase 3

| 合并ID | 原始编号 | 状态 | Commit Hash | 验证方式与结果 | 备注 |
| --- | --- | --- | --- | --- | --- |
| AUD-36 | QWEN-L1-01、QWEN-L1-02、12-18 CODEX-L1-04 | DONE | `f8b9fce` | 工作区格式、严格 Clippy、测试通过（782 通过、488 忽略）。隔离 PG18 整理 83 项通过，`organizer-probe` 编译通过 | 调度与执行移出 admin。验证写入关闭期间的观察不计入稳定次数、计划变化、锁、未决执行和恢复保护。网盘为本地模拟 |
| AUD-38 | QWEN-L3-02 | DONE | `32698f4` | 工作区三项检查通过。模拟旧代探测迟到取消，在限速窗口过去后验证新探测仍独占，同代取消后可以重新准入 | 删除无调用方的 `on_inconclusive` 公开接口 |

## 2026-12-19 Phase 2

基线 `c2d2520`，按[裁决顺序](00-master-plan.md#phase-2-解耦与加固)独立提交。仅使用本地临时目录、隔离 PostgreSQL 18 及离线 HTTP 样本。

| 合并ID | 原始编号 | 状态 | Commit Hash | 验证方式与结果 | 备注 |
| --- | --- | --- | --- | --- | --- |
| AUD-30 | 12-18 CODEX-L1-02、CODEX-L2-04、CODEX-L3-04 | PENDING_VERIFY | `9646000` | Rust 三项通过，777 通过、487 忽略。隔离 PG18 增量 18、同步 78，管理端 339 项和新增 3 项通过。备份 21 项、Web 类型检查、lint、构建与恢复页回归通过 | 在获准的隔离 NAS 上复核掉挂、别名、退役与重挂。检查错误卷文件、成功登记与刷新均为零。用 `vane admin --timeout-secs 120 recovery review` 核对变更，按[恢复顺序](../deployment.md#恢复顺序)确认后复查自检与写入 |
| AUD-31 | 12-18 CODEX-L1-01、CODEX-L3-07 | PENDING_VERIFY | `75517da` | Rust 三项通过，779 通过、487 忽略。离线双协议、双节点冷热缓存、HEAD、撤权与迟到响应通过。隔离 PG18 双代理、诊断与刷新播放 3 项通过 | 按用户决定只用离线样本。后续按 [Emby](../api/emby.md#权限与刷新) 和 [Jellyfin](../api/jellyfin.md#权限与版本) 用获准分权账号逐动作对照源站和两节点的新取链结果，已签发链接单列 |
| AUD-32 | 12-18 CODEX-L1-03 | DEFERRED | — | 用户明确暂缓 | 目标忙或失败后保留手动补扫 |
| AUD-33 | QWEN-L3-01 | DONE | \`99b6315\` | 运行级 Rust 三项通过，隔离 PG18 同步 79、增量 18、数据库 30 项通过。页文件、目录观察和检查点统一事务，失败提交与恢复重放通过 | 目录观察来自同一运行行，不在事务中发起外部 HTTP |
| AUD-34 | QWEN-L3-07 | DONE | \`5648290\` | Rust fmt、严格 Clippy 和工作区 779 项测试通过。异常收尾不再把数据库读取失败当作无记录，结算仅更新 RUNNING，失败返回可追踪的 RunSettlement | 未单独注入真实数据库收尾写失败。恢复对账仍是人工复核入口 |
| AUD-35 | QWEN-L3-05 | DONE | `9abeac3` | 工作区三项检查通过。普通请求与响应覆盖多行、大小写、逗号列表、合法多值头、Range、Cookie 与升级回归 | 代理日志用例曾漏记一条，单独复跑三次及完整复跑均通过，未确认原因 |

## 2026-12-18 Phase 1

基线 `83a1a52`，按[裁决顺序](00-master-plan.md#phase-1-止血与速赢)独立提交。七项均已完成。

| 合并ID | 原始编号 | 状态 | Commit Hash | 验证方式与结果 | 备注 |
| --- | --- | --- | --- | --- | --- |
| AUD-23 | 12-18 CODEX-L2-02、CODEX-L3-01 | DONE | `6d446ec` | Rust 三项通过，764 通过、479 忽略 | 两种方言的明确拒绝、5xx、用户隔离及迟到成功均已覆盖 |
| AUD-24 | 12-18 CODEX-L2-03、CODEX-L3-02 | DONE | `944c29d` | Rust 三项通过，767 通过、479 忽略 | 换默认源、同 ID 换键、移除版本、用户交错与迟到响应均已覆盖 |
| AUD-25 | 12-18 CODEX-L2-01、CODEX-L3-03 | DONE | `fbf553d` | Rust 三项通过，770 通过、479 忽略 | 离线 HTTP 与 TLS 双向升级、异常握手、鉴权、预检、转码和 HLS 通过 |
| AUD-26 | 12-18 CODEX-L2-05、CODEX-L3-05 | DONE | `a891a50` | Rust 三项通过，770 通过、482 忽略。隔离 PG18 通过 79 个不同用例 | 76 项同步、2 项锁、1 项多输出。嵌套输出改用堆分配后默认栈通过，取消、忙、释放、解锁未确认及来源收尾均覆盖 |
| AUD-27 | QWEN-L2-01、QWEN-L3-04 | DONE | `2836f00` | Rust 三项通过，774 通过、482 忽略 | 30 秒总期限。无首部、半途停读、慢速持续响应、错误脱敏和长连接通过 |
| AUD-28 | 12-18 CODEX-L3-06 | DONE | `3ede88f` | Rust 三项通过，777 通过、482 忽略 | 条目 4 MiB、用户 256 KiB、PlaybackInfo 8 MiB。分块、无长度、虚假长度、达限、超限和流式对照通过 |
| AUD-29 | 12-18 CODEX-L1-06、QWEN-L1-05 | DONE | `d600ad6` | Web typecheck、lint、build、123 项浏览器回归通过 | 任务列表仅读摘要字段，停止流程和编译期详情隔离通过 |

## 2026-12-17 发布前专项

基线 `026b72b`。本轮仅记录本地修复与回归。未执行真实发布、网盘操作或 NAS 验收。

| 问题 | 提交 | 结果 |
| --- | --- | --- |
| CODEX-L3-04 | 576af5d | 新建及移动保留未登记的临时文件 |
| CODEX-L3-05 | 40679cc | 复核被移出的内容，冲突时保留副本。NAS 需验证原子交换能力，见[文件保护边界](../features.md#受管文件与多目标输出) |
| CODEX-L3-06 | d1f788a | 隔离库抑制版本更新，确认返回 FileChanged 且统计未增加 |
| CODEX-L3-03 | 817ad46 | 到期及迟到终态均按超时保留回执 |
| CODEX-L3-02 | ae7b881 | 本地生成归档，检查安装入口及两份模板 |
| CODEX-L3-01 | 9cb02fd | 模拟已有标签，逐架构比对，通过后才继续打包 |

Rust 格式、严格 Clippy 与工作区测试通过，756 项通过、478 项默认忽略。另在一次性 PostgreSQL 18 上通过 73 项同步测试，加入版本冲突案例后单独运行新增 1 项通过。部署测试 101 项通过、3 项跳过。人工验收仍需验证真实挂载、备份恢复、通知及播放。

## 2026-12-05 Phase 2 继续修复

用户要求“继续修复剩下的”，授权继续处理剩余路线图并沿用独立提交；历史记录与报告保留。

| 合并ID | 状态 | Commit Hash | 验证与边界 |
| --- | --- | --- | --- |
| AUD-11 | DONE | `083efc6` | 格式、严格 workspace Clippy、workspace test 全通过（369 passed / 193 ignored / 0 failed）；隔离 PostgreSQL 同步集成 59 passed |
| AUD-04 | DONE | `efa0887` | 格式、严格 workspace Clippy、workspace test 全通过（370 passed / 194 ignored / 0 failed）；隔离 PG＋core HTTP 回归 4 passed |
| AUD-08 | DONE | `d4a4fbd` | fmt、严格 workspace Clippy、workspace test 全通过（373 passed / 197 ignored / 0 failed）；隔离 PG 停机 5 passed；resolver 12 passed |
| AUD-03 | DONE | `9e6464d` | fmt、严格 workspace Clippy、workspace test 全通过（382 passed / 198 ignored / 0 failed）；Token 27 passed、恢复文件 2 passed；真实 PG 恢复 1 passed、管理端 PG 77 passed |
| AUD-07 | DONE | `5fba8af` | fmt、严格 workspace Clippy、workspace test 全通过（382 passed / 199 ignored / 0 failed）；PG 1 项覆盖 3 组确定性交错 |
| AUD-09 | DONE | `682a9bd` | fmt、严格 workspace Clippy、workspace test 全通过（385 passed / 199 ignored / 0 failed）；sidecar 16 passed |
| AUD-02 | DONE | `c3f8a58`＋`c8aadc9` | 实际 pg_dump/pg_restore、91 秒真实时钟与 proxy 子进程恢复通过；fmt/Clippy/workspace 通过（385 passed / 200 ignored / 0 failed） |
| AUD-15 | DONE | `bff4680` | fmt、严格 workspace Clippy、workspace test 全通过（385 passed / 201 ignored / 0 failed）；真实 PG 新旧结构 1 passed；实际 Compose 生命周期 1 passed；部署 Python 22 passed |

### AUD-15 独立运行身份与迁移维护

- 两份 Compose 保留原初始化身份/密码，只给常驻 Vane 固定 vane_runtime 和独立运行密码；一次性 migrate 先执行迁移和授权，成功退出才允许 Vane 启动。维护容器无现有媒体/data_dir 挂载，仅连接 backend。fnOS 新部署产生两份不同的随机密码；旧部署只新增运行密码，保留原卷/主密钥/初始化密码。
- 运行身份无超级用户、建库、建角色、复制或绕过 RLS 属性，不拥有对象/角色成员关系，也没有 public 建表权限；只授权业务 DML、序列、函数，迁移历史只读。已有同名角色有高权限/所有权/CREATE 权限时拒绝并保留原权限。CLI 不读取应用配置/密钥、不启动网盘请求，错误固定脱敏，环境中的初始化/运行密码相同时拒绝。
- 启动精确核对已应用版本集合、成功标记和校验和，当前版本只读通过；缺失/失败/校验和损坏均拒绝。异常历史回归发现 SQLx 校验错误会留下会话迁移锁，已改为独立连接，成功显式关闭、错误/取消 Drop 关闭，不回池；带 5 秒超时的连续异常检查通过。
- PG 测试分别建新库和缺最后一条迁移的旧库，真实 CLI 升级并保留加密账号；覆盖特殊字符密码、错密码拒绝、已有超管/CREATE 角色拒绝且不撤权、禁止 DDL/改迁移历史/pg_read_file、DML/Advisory Lock、真实 App 启动与最终配额落盘、pg_dump/pg_restore 及再次授权。首次配额断言误查冷却列，改为实际 window_snapshot factor；异常历史实验曾因上述锁缺陷阻塞，终止的是测试进程及测试库，修复后完整 1 项通过（3.32 秒）。
- 新构建测试镜像（c8aadc9-dirty）在独立无外网/无宿主端口 Compose 项目演练：新命名卷 → migrate 成功 → 运行角色健康 → backup.py 实际备份 → 保留命名卷重建 PostgreSQL → 原密码/数据保留 → pg_restore → 重新授权及健康启动。初次密码负例误用容器内 loopback trust，改走容器网络进行密码认证，最终 1 项通过（12.414 秒），临时项目和卷自动清理。该流程已加入 CI。
- fnOS 初始化在临时 Linux 文件系统验证独立 64 位十六进制凭据、0600 .env、UID 10001 媒体目录及重复执行不覆盖；ARM 主机只模拟 Intel uname 检查，不称 NAS 真机验证。现有备份工具仍在 postgres 使用维护身份，无需给常驻 Vane 高权限。部署/数据库/架构/升级文档同步，历史候选不得与新增 migrate 的模板混用。
- 证据：[PG](verification/runtime-role-pg.txt)、[实际 Compose](verification/runtime-role-compose.txt)、[fnOS 初始化](verification/runtime-role-init.txt)、[部署 Python](verification/runtime-role-python.txt)、[镜像构建](verification/runtime-role-image.txt)、[Clippy](verification/runtime-role-clippy.txt)、[workspace](verification/runtime-role-workspace.txt)。未操作现有部署、真实网盘或媒体。

### AUD-02 实际数据库恢复演练

- 新建专用数据库、真实 App 组合根和 proxy 子进程。先备份修订 2，再变更 Host 至修订 3 并让 proxy 安装；停 core 后 pg_restore 真正恢复原数据库，再用原 data_dir/主密钥重启 core。
- 未调整健康时钟，实际等待 91.004 秒。90 次快照轮询继续携带已安装的旧 ETag，未确认修订 2，旧 proxy `/healthz` 返回 503。停止测试 proxy 关闭流量入口，核对 core 恢复后的 Host/修订，再启动 proxy；无条件 bootstrap 后健康 200，实际 Host 请求到达模拟媒体服务器。
- 新增 ignored 测试须显式提供 VANE_TEST_DATABASE_URL 与 VANE_TEST_RESTORE_CONTAINER；只在临时容器创建唯一数据库，测试后删除。初次编译补齐 ConnectOptions 导入和清理变量所有权后通过，运行 93.82 秒。没有恢复现有部署或改动真实流量。
- [演练原始输出](verification/snapshot-restore-pg.txt)、[Clippy](verification/snapshot-restore-clippy.txt)、[workspace](verification/snapshot-restore-workspace.txt)。此前 PENDING_VERIFY 现关闭，历史缺证记录保留。

### AUD-09 共享任务根与协议容量

- Snapshot version=2 将全部任务根移至顶层，一次校验后实例共享同一 Arc；实例 allowed_tasks 保留原授权边界。捕获仅去重相同元组，相同 ID 不同根不静默覆盖。旧/缺失字段版本失败关闭，与 resolve v2 一并成组升级，不做旧协议重试。
- 有界序列化及接收共用 2 MiB 上限，按 UTF-8 JSON 实际字节含转义计算；生产者超限 503，不生成 ETag、304 或节点快照在线记录。拒绝接收保持旧快照且不续健康；不截断根。
- 实际 HTTP 验证 40 实例×1000 根，每实例只授权一个任务；长路径/中文/引号/反斜杠无损，正文小于 300000 字节，所有实例共享 Arc。精确 2 MiB 成功、超过一字节两端拒绝；重复/冲突根、缺根和旧 wire 拒绝。首次测试编译克隆了 Arc 而非路由实体，修正后 16 项 sidecar 全通过。
- [sidecar](verification/snapshot-capacity-sidecar.txt)、[Clippy](verification/snapshot-capacity-clippy.txt)、[workspace](verification/snapshot-capacity-workspace.txt)。架构文档注明任意路径长度或密集授权组合仍受总字节上限，回退旧格式前必须重新核对容量。

### AUD-07 媒体服务器 PATCH 并发覆盖

- PATCH 通过同一 SELECT FOR UPDATE 事务读取、合并、领域校验和完整写回，确认行命中后提交，再重载路由。仓储 update 接受调用方事务执行器，保留既有池调用兼容；不增加迁移或网络事务。
- 隔离 PG 通过真实行锁及 pg_blocking_pids 确认交错，覆盖停用＋改名、换密钥＋改路由、删除＋PATCH。未指定字段保留最新提交值，删除先提交返回 404，只有实际提交推进 route revision，成功重载修订一致。
- [PG](verification/server-patch-pg.txt)、[Clippy](verification/server-patch-clippy.txt)、[workspace](verification/server-patch-workspace.txt) 均通过；行为契约同步 architecture/database。

### AUD-03 新凭据所有权与持久恢复

- TokenOrchestrator 自有受管理注册表，刷新不随播放/同步/审批调用方取消。收到新凭据后先登记 pending，使用独立 TokenRecovery(account_id) AAD 将版本与凭据整体加密，以 0600 临时文件写入、fsync、不覆盖重命名和目录 fsync，之后才首次 await CAS。恢复目录 0700 且 core 生命周期独占文件锁。
- 启动读取并重放记录，只做 CAS、不刷新上游；写入成功、更高版本赢家已读到或账号确认删除后清理。读赢家失败保留；数据库版本回退、坏密钥/篡改/损坏/冲突/symlink 拒绝自动恢复。完整临时记录也能恢复。文件写失败仍尝试 DB 保存，双失败保留内存并明确报错。停机在同一截止时间内排空刷新并 join，再关 DB 池。
- 取消等待上游响应、首次 CAS 阻塞、首次退避强制中止均有回归；子进程直接 exit 跳过全部 Drop，重建编排器后从文件恢复，覆盖原版本、重新授权赢家及账号删除，验证无重复刷新与无明文泄露。真实 PostgreSQL 行锁令写入 100ms 超时，重建后 CAS 成功且只刷新一次。全部管理端 PG 77 passed；首次重启夹具保留旧 App 导致目录锁拒绝，改为模拟真正退出、释放旧实例后通过。
- 架构、数据库、运维文档写明保留 data_dir/主密钥、旧备份包不含运行恢复目录、回退前清空已重放记录及 fsync 保障边界。上游轮换但响应丢失、收到响应至 fsync 间强杀、磁盘故障仍不承诺跨系统原子恢复；不把这些固有窗口描述为全部消除。
- 证据：[workspace](verification/token-recovery-workspace.txt)、[Clippy](verification/token-recovery-clippy.txt)、[PG 恢复](verification/token-recovery-pg.txt)、[管理 PG](verification/token-recovery-admin-pg.txt)。未操作现有部署或真实网盘。

### AUD-08 停机准入与统一预算

- RunRegistry 的关闭与派发共用互斥门；调度器、事件槽位、授权守卫在派发前创建，未轮询即拒绝也释放资源。已预约的新运行在任务锁内记 ABORTED_ERROR，暂停运行不改状态；管理请求返回 503。取链拒绝清理 singleflight cell，使用保留最新值的 watch 通知，避免先拒绝、后订阅时丢失结果。
- main 保留并汇合调度器、预热、专用监听器与普通监听器；全部阶段共享信号时刻起的截止时间。后台运行、取链、告警和刷新子任务取消后 join，最后配额写回与关池不额外增加预算。blocking 文件操作保留已有任务锁租约，不能提前解锁；不宣称硬实时退出。
- PG 交错覆盖调度器卡在 DB 后关闭准入、预约后拒绝派发、暂停恢复保留、最终配额写入被锁阻塞，以及既有运行配额收尾和锁释放。首次暂停用例使用 FULL 请求碰到已有模式冲突，改为 INCREMENTAL；完整测试发现 watch::send 在无订阅者时丢失立即拒绝结果，修为 send_replace 后专项与全套通过。
- 证据：[PG](verification/shutdown-pg.txt)、[resolver](verification/shutdown-resolver.txt)、[Clippy](verification/shutdown-clippy.txt)、[workspace](verification/shutdown-workspace.txt)。Token 强制取消与退出恢复继续由 AUD-03 独立处理。

### AUD-04 当前实例授权

- 请求新增可信路由选中的 media_server_id，core 使用单条 SQL 将声明任务集与当前实例启用状态、数据库绑定相交。CDN 缓存命中不绕过；等待取链后再次查库且校验账号，阻止在途撤权及账号变化后返回旧 URL。
- shared 仅接受双 null；strict core 拒绝旧快照发来的 shared 请求，返回前重查策略。`/p/` 本地配置入口同样防止在途 shared 请求越过 strict 切换。协议 version=2 必须显式声明，缺失/旧版/未知版拒绝；新 proxy 遇旧 core 拒绝不会回退旧协议。架构/数据库已写兼容矩阵和最后查询后的并发窗口，已发出的 CDN URL 不在撤销范围。
- 真实 PG、DirectLinkResolver、core HTTP 和 SnapshotSync 验证缓存命中后解绑/停用、跨实例/空集、旧 snapshot 503、已提交解绑后实际路由重建超时、等待 CDN 期间撤权及 shared→strict。首次故障注入使用非法实例行，但构建器按现有约定跳过坏行；改用隔离数据库 route_config_state 表锁＋100ms 语句超时，确认重建失败而 resolve 仍正常执行，4 项全部通过。
- 证据：[PG](verification/authorization-pg.txt)、[Clippy](verification/authorization-clippy.txt)、[workspace](verification/authorization-workspace.txt)。本项未操作现有部署；发布须按契约成组升级 core/proxy。
- 另启用 test-hooks 跑确定性交错 resolver 与 sidecar 回归，全部通过，见 [hooks 输出](verification/authorization-hooks.txt)。

### AUD-11 当前对象归属

- 普通更新、移动源及自动/审批删除统一按原登记内容核验：STRM 规范 URL/别名，元数据非空 SHA1＋大小；不符、symlink、无 SHA1 元数据均不覆盖、移走或删除。删除共用 `unlink_owned`，缺失仍幂等成功。
- 更新冲突保留旧内容事实并报告文件错误；移动记 CONFLICT_MOVE；审批保留 PENDING、返回 409 local_ownership_conflict，跳过远端复核不能绕过。修复了 MOVING 孤儿意向仅凭旧路径存在就重新纳管的入口；父目录非目录不再当作缺失。
- 4 项新 PG 测试共覆盖 30 组场景：原地改写、原子替换、symlink、缺失/原件对照、元数据无 SHA1/原 SHA1、意向恢复和后续重试；全部 59 项同步 PG 回归通过。初次 2 个用例误用只接受成功报告的辅助函数；改为验证实际类型化错误、终态与 deleted=0 后通过。
- [PG 输出](verification/ownership-pg.txt)、[Clippy](verification/ownership-clippy.txt)、[workspace](verification/ownership-workspace.txt) 留存。使用新临时 PostgreSQL 18 与临时目录，未操作既有数据库或媒体文件。NAS 真机文件系统未验证；强指纹检查与 syscall 非跨进程原子，外部写者须协调停写，契约明确不保证抵御并发恶意替换。

当前合计：15 DONE / 0 PENDING_VERIFY / 0 TODO / 1 DEFERRED。AUD-14 缺目标 NAS/实际规模及 release RSS/并发测量，保持 DEFERRED；不据桌面或微基准编造容量限制。所有原始报告保留，未执行 closeout。

本轮两个专用 PostgreSQL 容器、实际 Compose 演练项目/卷及验证镜像标签均已清理；已有部署未参与测试或清理。

- 起始日期：2026-12-05，Asia/Shanghai。
- 路线图：[00-master-plan.md](00-master-plan.md)。本日志记录重新裁决前已执行的 Phase 1 四项：AUD-01/02/05/06；Phase 2 尚未执行。2026-12-05 重新裁决已将 GPT 报告纳入总计划，新增的 Phase 1 候选不属于这里的历史修复批次。
- 起点：`main` @ `1149771a746b60ab91fdc4ec07685adafc40a3b8` 加已有工作树。
- 用户明确授权在当前目录修复，保留并精确隔离现有未提交改动。原有 17 个文件的哈希及 tracked diff 已在本地 `verification/` 留存，暂存区起始为空；不会把播放诊断、前端或 `.gitignore` 改动纳入修复提交。
- 技能引用的 `phase1-executor.md` 实际文件名为 `references/fix-executor.md`，已阅读；日志路径以 SKILL.md 和路线图约定的本文件为准。
- 失败时只回退本项新增改动，不执行整树 checkout；保护用户已有工作优先。

| 合并ID | 原始编号 | 状态 | Commit Hash | 验证方式与结果 | 备注 |
| --- | --- | --- | --- | --- | --- |
| AUD-01 | CODEX-L3-02 | DONE | `725761c` | fmt / 严格 Clippy / workspace test 全通过（362 passed，183 ignored）；搜索 Mock 4 项、隔离 PG 审批 3 项通过 | 显式搜索完整性，证据不足保留审批 |
| AUD-02 | CODEX-L1-02 | PENDING_VERIFY | `c3f8a58` | fmt / 严格 Clippy / workspace test 全通过（366 passed，183 ignored）；3 项同步 Mock＋2 项 snapshot 回归通过 | 代码已修复；真实 core 数据库恢复与节点摘流/重启演练待验证 |
| AUD-05 | CODEX-L3-01 | DONE | `b544fd3` | fmt / 严格 Clippy / workspace test 全通过（367 passed，183 ignored）；4 项组合快照回归通过 | 首次安装真实修订 |
| AUD-06 | CODEX-L2-02 | DONE | `20e71fd` | fmt / 严格 Clippy / workspace test 全通过（367 passed，184 ignored）；隔离 PG 审批 4 项通过 | 两处 DB 读取失败保持审批可重试 |

## 验证基线

`cargo test --workspace --offline` exit 0：360 passed、182 ignored，原始结果保存在本地 `verification/baseline-test.txt`。HTTP 使用本机 Mock；另启动独立、临时存储的 PostgreSQL 18 容器验证 ignored 测试，不连接现有数据库。

## 执行记录

### AUD-01

- SearchResult 显式表达完整性；满页、转换丢行均不能证明不存在，缺失 data 为协议错误。命中目标仍允许取消删除，未命中且不完整保留 PENDING。
- 新增 2 项驱动 HTTP Mock 测试和 1 项真实 PG/临时磁盘审批回归。前两次测试失败来自夹具（缺少必填字段、非数字 FileId），已修正；最终相关测试及完整门禁全部通过。
- 正式架构和数据库契约已同步。未实现搜索自动翻页；这是保守边界，不通过跳过远端复核绕过。

### AUD-02

- 条件请求、快照安装和 ETag 确认串行执行；拒绝低修订不续健康、不提交错误 ETag，并保留现有使用计数。304 必须关联已应用 ETag，携带不同 ETag 的响应拒绝。
- 新增 3 项真实 HTTP Mock 同步测试与 1 项计数保留回归，覆盖低修订、错误/无条件 304、正常前进和并发轮询；完整提交门禁通过。
- 架构及 operations-p2 已写明协调恢复流程。自动化验证没有执行真实数据库备份回退，故保留 PENDING_VERIFY：隔离环境恢复 core 数据库至低修订，确认旧 proxy 持续同步失败并在 90 秒阈值后 `/healthz` 为 503；核对恢复配置，将节点摘流重启，确认新快照、路由、健康后恢复流量。应与 AUD-05 成组部署后演练。

### AUD-05

- 新增版本化 ProxyState 初始化入口，bootstrap 在发布服务状态前原子保留 cfg/table/config_revision；既有无版本构造入口继续使用 0。
- 新增首次 100→304→80 拒绝→101 接受的真实 HTTP Mock 回归；与 AUD-02 的全部快照测试及完整门禁通过。architecture §9、database §2.12 已同步。

### AUD-06

- revalidate 区分业务失效与类型化 Db 错误；仅已证明的版本、状态、路径等失效关闭为 SKIPPED_STALE，数据库查询或领域还原错误直接中止审批，保留有效 PENDING、DELETE_FROZEN 与本地文件。
- 在独立临时数据库内注入两处读取故障：首个媒体查询因表锁触发 statement timeout（随后 pending_deletes 写入仍成功）；路径占用查询遇到非法领域数据。两次故障后同一审批 ID、媒体行和文件均保留，清除故障后成功重试原审批。
- 审批 PG 回归 4 项通过，覆盖已有业务失效、远端协议错误及不完整搜索行为。fmt、严格 Clippy、完整 workspace test 全通过；实际命令与结果保存在本地 verification/aud-06-*.txt。database §4.4 已同步。

## 本轮结果

- 四项 Phase 1 代码修复已分别提交；三项 DONE，AUD-02 保留 PENDING_VERIFY，未将自动化测试代替真实恢复演练。Phase 2 五项仍未开始。
- 最终门禁：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline -- -D warnings`、`cargo test --workspace --offline` 均 exit 0；默认测试 367 passed、184 ignored、0 failed。另行执行的隔离 PostgreSQL 审批测试为 4 passed、0 failed。
- 扣除本轮明确新增的文档契约后，原有 17 个文件的 SHA-256 与修复前一致；未暂存其改动。审计路线图状态已同步，本轮两个审计文档的 14 个本地链接检查通过。
- 本轮自行创建的临时 PostgreSQL 容器已停止并自动删除；未连接或修改现有数据库。过程日志、裁决稿和其他审计输入保留在本地，未执行 closeout、部署或推送。

## 2026-12-05 重新裁决后的修复核对

- 核验基线：`main` @ `5a90a17b95a12ec3df85d43aee5a5e06fbacf286` 加既有工作树；本次仅更新审计文档，没有新增修复提交或重跑 Cargo/PG 测试。
- `725761c`、`c3f8a58`、`b544fd3`、`20e71fd` 均在当前 HEAD 祖先链中。相关生产源码和直接回归测试从 `20e71fd` 到当前工作树无差异；已重新阅读完整性判定、审批错误分类、快照安装确认、首次 revision 初始化及对应测试断言。
- 从原始 workspace 日志重新汇总：AUD-01 为 362 passed / 183 ignored，AUD-02 为 366 / 183，AUD-05 为 367 / 183，AUD-06 为 367 / 184，均为 0 failed。最后一次隔离 PG 审批记录为 4 passed。AUD-01 PG 日志含第一次夹具 file_id 无效的失败和修正后的 3 passed，按最终结果判定，保留失败历史。
- 当前状态不变：AUD-01/05/06 为 DONE；AUD-02 的代码与自动化已完成，但实际 core 数据库回退、90 秒健康失效、摘流及 proxy 重启收敛仍无演练证据，继续 PENDING_VERIFY。
- 新总计划保留原有 AUD-01 至 AUD-09，新增 AUD-10 至 AUD-16；共 16 项，其中 3 DONE、1 PENDING_VERIFY、11 TODO、1 DEFERRED。已修复远端搜索完整性和数据库错误分类，不代表审批的当前文件归属（AUD-11）及配额反馈（AUD-12）也已修复；快照确认修复也不消除当前授权核对（AUD-04）。
- 原始厂商报告和此前执行记录保留为历史证据；当前处置与后续验收要求以总计划为准。本次重新裁决不授权自动继续修复，也不构成生产恢复或发布验收。


## 2026-12-05 后续 Phase 1 批次

用户明确要求“把这些提交了 然后再修复”。原有改动已分为 `e167469`（本地工具/临时文件忽略）、`dd8cd02`（竞品文档）、`1fdf3d9`（审计汇总与历史证据）、`466f195`（播放失败诊断）四个提交；开始修复时业务工作区干净。

本批起点：`main` @ `466f195`。重新运行基线 fmt、严格 workspace Clippy、workspace test（367 passed / 184 ignored / 0 failed）；前端 typecheck、lint、build、浏览器测试（56 passed）通过，390 暗色与 1440 亮色截图已检查。首次默认沙箱拒绝 Chromium 启动及 HTTP Mock 本机端口；扩大本机执行权限后重跑通过。使用自行创建的独立 PostgreSQL 18 临时容器，无现有数据卷。

| 合并ID | 原始编号 | 状态 | Commit Hash | 验证方式与结果 | 备注 |
| --- | --- | --- | --- | --- | --- |
| AUD-10 | GPT-L3-01 | DONE | `978c765` | fmt / 严格 workspace Clippy / workspace test 全通过（367 passed / 186 ignored）；隔离 PG 2 项通过 | 页提交和全局检查点串行发布 |
| AUD-12 | GPT-L2-02、GPT-L3-03 | DONE | `373ec8f` | fmt / 严格 Clippy / workspace test 全通过（367 passed / 187 ignored）；隔离 PG 审批 5 项通过 | 真实响应反馈与持久冷却 |
| AUD-13 | GPT-L2-03、GPT-L3-04 | DONE | `c78b736` | fmt / 严格 Clippy / workspace test 全通过（369 passed / 187 ignored）；Token 20 项通过 | pending 与版本选择受同一账号锁保护 |
| AUD-16 | GPT-L1-05 | DONE | `6d6888b` | fmt / 严格 Clippy / workspace test 全通过（369 passed / 189 ignored）；SQLx 特殊密码、隔离新旧卷连接及 22 项部署测试通过 | 原始密码经 PGPASSWORD 传递 |

### AUD-10 后续修复

- 普通页和过滤空页共用提交入口：锁内克隆候选 BFS 状态、推进游标、提交页面及检查点，成功后才发布内存状态。HTTP 在锁与 SQL 事务之外；失败/取消不会让另一 worker 提交超前进度。
- 隔离 PG 用未提交的竞争 INSERT 精确阻塞单页，分别阻塞两个 worker，放行另一响应后验证检查点及 staging 未推进；中断后启动对账保留同一 run_id，原页均重扫。另取消真实 SQL 语句验证失败终止；两种路径均保留文件与 missing_scans=0，过滤目录不发 HTTP。首次故障用例因夹具行阻塞终态清理超时，调整释放顺序后两项全部通过。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline -- -D warnings`、`cargo test --workspace --offline` 均 exit 0（367 passed / 186 ignored / 0 failed）。定向 PG 2 passed。历史 AUD-10 所述为修复前控制流，当前验收以本记录为准。

### AUD-12 后续修复

- 删除审批搜索与分页统一执行准入→HTTP→结果反馈：只有真实成功反馈 on_success；真实 429 打开共享 SyncBreaker，并按 governor 剩余时间持久化 sync_cooldown_until。启动时 seed 持久冷却；本地配额拒绝不发 HTTP、不重复减速或延长冷却。
- 非 429 错误及取消释放半开探测占用，保留半开状态与 AIMD 因子；鉴权刷新后的唯一重放再次获取配额。实际 429 和失败均保持未验证条目 PENDING，不删盘。
- 新增真实 PG＋Mock 回归覆盖搜索、父目录列举、AuthExpired→刷新→429，阻塞 HTTP 验证半开未提前关闭，验证本地拒绝无调用/无第二次减速、冷却持久化、后续成功关闭熔断。连同已有完整性/DB 故障等审批回归 5 passed；首次编译的测试类型导入路径错误已修正。
- fmt、严格 workspace Clippy、workspace test 均 exit 0，默认 367 passed / 187 ignored / 0 failed。

### AUD-13 后续修复

- `refresh_rejected` 在账号互斥＋刷新会话锁内处理 pending、读取版本及选择凭据。pending 自身被拒且仍不能持久化时返回类型化 PersistencePending，保留缓冲，不返回数据库旧 Token、不刷新已轮换的旧 refresh token。持久化成功后才能刷新新版本；正常 load 的 pending 操作也在同一账号互斥内。
- CAS 冲突后成功读取赢家才移除 pending，读失败保留；恢复后采用重新授权/并发刷新赢家。新增测试覆盖每轮 8 个并发调用、DB 可读写失败及读写失败、恢复后唯一刷新、重新授权赢家及冲突后读失败。
- Token 专项 20 passed；fmt、严格 workspace Clippy、workspace test 均 exit 0（369 passed / 187 ignored / 0 failed）。本项只关闭存活进程中的凭据选错；AUD-03 的强制取消与进程退出恢复仍 TODO。

### AUD-16 后续修复

- 根 Compose 与 fnOS 采用无密码 VANE_DATABASE_URL＋独立 PGPASSWORD，PostgreSQL 仍接收同一原始 POSTGRES_PASSWORD，无需改旧密码、无配置解析器/迁移变更。示例环境与 architecture/database/fnOS 文档同步说明原值、dotenv 引号、URL 显式密码优先级及保留旧卷升级。
- 新增 ignored PG 测试在子进程隔离环境中调用真实 vane_db::connect / SQLx，验证含 `# / ? % @ + $`、引号、反斜杠和空格的合成密码；正确→错误→正确三次连接，不改密码，错误密码反例确实失败，输出不含密码。角色测试后删除。
- 两份 Compose 渲染回归通过。首次断言未考虑 canonical 输出将 `$` 重新转义成 `$$`，按格式修正；独立容器再次确认实际接收的是原始单 `$`。隔离 Compose 新建专用卷，真实 SQLx 连接成功；保留该卷、改变初始化环境密码并重建数据库容器后，仍以原密码连接成功，验证旧卷无需改密码。最初就绪探测误命中仅供初始化的本地 socket 服务，改为等待最终 TCP 服务后通过。临时项目与专用卷均已删除。
- `sh -n` 通过；fnOS init.sh 在无网络临时 Linux 文件系统中生成 64 位十六进制密码，验证 .env 为 0600、新媒体目录 owner=10001。当前 Docker 为 ARM，仅 uname 架构探测模拟 x86_64，未宣称 Intel NAS 真机部署验收。
- fmt、严格 workspace Clippy、workspace test 均 exit 0（369 passed / 189 ignored / 0 failed）；PG 密码测试 1 passed；部署 Python 22 passed（其中 Compose 5 项）。

## 后续批次最终汇总

四项原子修复：`978c765`（BFS 检查点）、`373ec8f`（审批配额）、`c78b736`（pending 凭据）、`6d6888b`（数据库密码传递）。Phase 1 新增队列全部 DONE；AUD-02 仍 PENDING_VERIFY，Phase 2 七项尚未执行，AUD-14 仍 DEFERRED。

留存实际输出：[检查点 PG](verification/followup-checkpoint-pg.txt)、[审批 PG](verification/followup-approval-pg.txt)、[Token](verification/followup-token.txt)、[密码 PG](verification/followup-password-pg.txt)、[新旧卷部署](verification/followup-password-deployment.txt)、[fnOS 初始化](verification/followup-fnos-init.txt)、[部署 Python](verification/followup-deploy-python.txt)、[最终 Clippy](verification/followup-final-clippy.txt)、[最终 workspace](verification/followup-final-workspace.txt)。记录保留初次夹具失败及修正结果；以最终成功结果为准。临时脚本、原始工作副本和 current 日志继续留在本地，不纳入提交。

本轮自行创建的临时 PostgreSQL 容器及密码部署验证项目/专用卷均已删除，结束时 Docker 定向查询为空。93 个本地文档链接有效；16 项状态核对为 7 DONE / 1 PENDING_VERIFY / 7 TODO / 1 DEFERRED。提交均保留在本地 main；未推送、未操作现有部署、未执行 closeout。
