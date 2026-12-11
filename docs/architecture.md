# 现有架构概览

更新日期：2026-12-11。本页概括当前本地原型的模块归属和运行边界；目标架构与实施顺序见[原型重设计](prototype-architecture-redesign.md)，当前进度见[项目状态](status.md)。R1–R2 的[持久入库请求](library-requests.md)、R3 的[目录观察和清理](library-reconciliation.md)及[media 域](media-integration.md)分别记录本地增量。

接续路线第 5 项的现行账号职责见[共享 cloud](cloud-access.md)：账号/凭据实体与端口、刷新、配额和发送闸门已迁入 cloud；core 不再拥有账号或凭据实现，server 保留基础设施装配。本文其他部分仍按各专题标明的实现批次解释。

## 产品与主链路

Vane 将网盘文件映射为本地受管 STRM，并同步选定字幕、NFO 和图片，交给 Emby/Jellyfin 建库。客户端经媒体服务器用户鉴权和 Vane 内容范围检查后，Direct Play 获得指向网盘 CDN 的单跳 302；转码请求回到媒体服务器处理。

115 是现有网盘接入。媒体协议证据以具体版本为边界，已有 Emby 4.9.5.0、Jellyfin 10.10.7 的专项记录；实际客户端覆盖见[验收矩阵](operations-p1.md#客户端兼容矩阵与验证边界)。302 发出后的 CDN 可达性和解码结果由客户端验证。

## 运行形态与信任边界

| 角色或入口 | 现有职责 |
| --- | --- |
| all | 单进程组合 core 与播放代理 |
| core | 业务数据库、凭据、同步/整理/预热/告警、共享取链与账号配额 |
| proxy | 媒体反代、客户端鉴权、路由及路径缓存；通过内部协议请求 core，不持网盘凭据或数据库连接 |
| 客户端播放入口 | 路由到媒体实例，校验用户权限和实例允许的任务范围 |
| 内部 resolver | 供媒体服务器探测与转码取链；现有 shared/strict 策略各有明确网络边界 |
| 管理入口 | 配置、控制、诊断；浏览器会话、CLI、Webhook 和 Sidecar 使用各自身份边界 |

单 core + 多 proxy 已有实现。现有内部协议、快照修订、健康状态和恢复流程见[节点契约](reference/architecture-baseline.md#9-phase-3core-与无状态-proxy2026-12-03)；R2 本地增量的逐节点访问范围见[节点授权](proxy-grants.md)，验证与部署状态单独记录。

播放隔离依赖实例绑定与媒体用户权限两层检查，缓存不代替授权；core 以当前绑定复核解析请求。严格内部解析不得降级为共享授权。精确端点及媒体方言差异见[授权契约](reference/architecture-baseline.md#3-多-emby--jellyfin-隔离用户鉴权与-302-反向代理)。

## 业务能力与文档归属

| 能力 | 现有边界 | 详细文档 |
| --- | --- | --- |
| 网盘接入 | OAuth、独立事件凭据、账号身份、共享配额与冷却 | [账号设置](open115-account-settings.md)、[双凭据](open115-single-scan-auth.md)、[云下载](open115-offline-tasks.md) |
| 同步入库 | 固定请求、范围核对、事件/时间增量、Webhook、受管物化、缺失门控 | [持久请求](library-requests.md)、[物化契约](library-materialization.md)、[目录核对](library-reconciliation.md)、[事件协议](open115-events.md)、[外部触发](ecosystem-triggers.md) |
| 远端整理 | 显式收件箱规则、预演、KEEP 写入与恢复、可靠入库交接 | [整理契约](inbox-organizer.md)、[写协议](open115-organizer.md)、[未发布格式扩展](inbox-organizer-formats.md) |
| 媒体集成 | 绑定实例刷库、低速预热、新入库定向意向 | [预热与保存器边界](mediainfo-prewarm.md)、[新入库预热](operations-p1.md#新入库自动预热) |
| 播放 | 媒体方言、两层授权、直链缓存、分流及转码回源 | [播放策略](operations-p1.md#播放分流与网络适配)、[网页播放](jellyfin-web-playback.md)、[诊断](playback-diagnostics.md) |
| 管理运维 | 日常策略、会话、日志、通知、备份和 CLI | [策略](admin-policies.md)、[会话](browser-sessions.md)、[运维](operations-p2.md)、[CLI](admin-cli.md) |

## 同步与文件安全

运行记录保留 FULL、INCREMENTAL、EVENT、PATH_TRIGGER 和显式文件修复，用于执行适配与历史证据；现行入库入口按请求的来源、范围、动作和固定身份取得运行资格。完整扫描由管理员指定目录；事件与时间增量补充变化，不能证明全库已经一致。生产清理由持久单层 reconcile 请求进入；手动 FULL 请求只新增/更新。低层 FULL 接续与冻结审批使用 library 的共用清理规则，必须具备完整观察、原 ID 事实、两个独立观察及 24 小时宽限、双预算和当前受管内容证据。

受管关系不等于对同路径文件的永久修改许可。写入、移动、删除和恢复都须检查当前对象的归属；非托管文件保持保护。数据库意向与外部副作用分开提交，崩溃恢复依据持久证据核验，外部网络不在开放数据库事务内执行。

整理的远端写入使用独立计划、逐步证据和恢复判断；未知写入结果不能直接重放。整理完成与入库结果分别记录，详见[完成交接](inbox-organizer.md#完成后的同步交接)。

入库请求已分离来源、范围和动作策略；持久单层观察、目录轮转、已知子树核对与缺失门控已有本地实现。Open115 确定 Missing 与完整自动收敛仍待协议/整体验证，实际自动 unlink 保持关闭；当前边界见[目录核对](library-reconciliation.md)。

## 配置与持久化

启动配置负责监听、数据库、密钥和进程级参数；业务实体保存在 PostgreSQL。日常策略可由数据库覆盖启动值，运行时快照记录实际应用状态；保存成功与节点生效分开表达。[日常策略](admin-policies.md)是这组覆盖与生效语义的文档入口。

文件意向、运行进度、事件提示、预热和整理日志属于持久状态；近期日志、节点在线信息及部分播放统计为有界内存观测，不能当作完整审计。数据分组与恢复入口见[数据库概览](database.md)。

## R1 本地增量与模块边界

新增 vane-library、vane-cloud 和 vane-jobs；请求业务规则、受控目录观察、通用调度分别归属对应模块，vane-db 实现存储端口，server 装配并适配现有安全物化器。Webhook 已有独立持久受理、固定目标与运行身份、结果查询、取消和恢复。详细接口、预算和过渡边界见[请求契约](library-requests.md)。整理新完成请求和 R4 首批管理手动扫描已接入同一调度器，手动扫描返回持久请求并保存模式、目录与一次运行选项。增量 cron 已使用独立来源、持久游标及同一 worker 执行；事件批次已按独立目标集合与成员代次进入同一 worker，旧共享密钥 Webhook 已退役为 410 迁移提示，发送脚本使用任务专用凭据和稳定幂等键；接口及旧数据范围见[接入迁移](ecosystem-triggers.md#旧接口接入)。

## 现有模块与重设计的关系

R3 新增 `vane-media`，媒体实体、权限方言、受检元数据、轨道规则和刷新应用服务已有独立实现。db 实现 media 存储端口，proxy 使用权限协议，server 装配同一个后台媒体客户端并保持预热持久栅栏；正常入库完成通过数据库事务交接持久刷新意向；sync 保留预热使用的去抖输出端口。当前精确依赖门禁由 `crates/vane-core/tests/workspace_dag.rs` 核验，media 不依赖 db、sync 或 proxy。预热排程、进度、命令、执行编排和受管证据已归属 media；db 适配执行存储，jobs 承担轮询/有界派发，server 桥接运行环境与锁。现行 library 实体已迁入 `vane-library`，media 直接使用同一受检实体；容量/恢复过渡范围见[media 说明](media-integration.md#过渡范围)。

重设计前实现由 core、drivers、db、sync、proxy、server 六个 Crate 组成；Rust/Tokio、Axum/Hyper、SQLx/PostgreSQL 和嵌入式 React 管理台是已有技术选型。精确历史结构及配置键按需查阅[详细基线](reference/architecture-baseline.md)。

固定六 Crate 的依赖图已从开发规范中解除。新模块按业务所有权、端口和适配器划分，已确认的目标集中在[重设计方案](prototype-architecture-redesign.md)。

| 方面 | 现有行为 | 新设计目标 |
| --- | --- | --- |
| 同步组织 | 请求已分离来源、范围、动作与固定身份；运行模式只保留适配与历史记录 | 观察与完整性持续由业务域解释 |
| 工作受理 | 所有入库生产者使用同一持久入口 | 持久请求和可追踪的目标履行 |
| 自动核对 | 单层观察、目录轮转和缺失门控已有实现；确定 Missing 与消失子树处置仍缺 | 完整周期修复与受门控自动清理 |
| 内容隔离 | 实例绑定与用户权限，受信 Sidecar 调用 | R2 已显式约束每个 proxy 的获准实例范围 |
| 模块边界 | cloud/library/organizer/media 拥有业务状态和资格，sync/db 提供端口适配，jobs 管理执行机制 | 保持窄接口与共享账号资源，按已知需求扩展 |

部署操作继续参考[镜像安装](deploy-images.md)、[飞牛部署](deploy-fnos.md)和[既有版本升级](upgrade-0.4.md)。旧版本验收与阶段排期已移入[历史目录](history/README.md)。

R3 第八批将整理业务移至 `vane-organizer`，拥有规则、计划、执行/完成证据、处置及只读核验应用服务。db 实现核验持久端口，server 提供共享网盘读取和会话锁装配；控制台将只读核验与明确终止分开。原日志与占用解除的区别见[未知写入处置](organizer-disposition.md#未知写入的只读核验与处置)。

接续第 6 项观察及执行子批把完整分页、预演遍历、执行布局构造、新建与恢复资格和写执行应用服务归入 organizer，依赖共享 cloud 的分页事实端口。server 适配 PostgreSQL 会话锁、存储与原子交接、共享网盘和进程生命周期；旧 server 扫描与执行说明的业务归属已由[整理契约](inbox-organizer.md#keep-执行器)替代。library 规则、物化及固定运行资格的现行归属见下文。

R3 第九批增加[旧备份恢复后的写入准入](recovery-admission.md)。离线准备写入持久保护状态；启动后先取消或处置旧工作、核验当前身份与根绑定，再由管理员明确开放。该流程同时阻止旧凭据自动刷新，并在开放事务中重置缺失宽限进度；未知本地意向继续阻断。

## R3 资源准入增量

共享网盘发送限流归属 cloud 的 `traffic`，drivers 仅重导出同一实现；受 core 中受检资源策略约束，由 server 统一装配到 Open115、事件和 CDN 元数据传输。通用有界 FIFO 容量归属 jobs，sync 对 jobs 的单向依赖覆盖全部执行入口；业务决定等待、重试和恢复资格。后台份额、配置及整理未决记录语义见[资源准入](resource-admission.md)。

接续第 6 项的 library 实体子批将任务/受管文件、文件状态、预算、过滤、分类和命名规则从旧 core/sync 归入 library，db、sync、media 和 server 直接调用同一实现。core 保留共享 ID、路径和 URL 原语；media 增加单向 library 依赖，精确图由 workspace DAG 门禁核对。[完整物化执行编排](library-materialization.md)已迁入 library，sync 仅实现数据库、共享 cloud/CDN 与受管文件效果；固定运行策略、预约后复核、完成判定与恢复资格也由 library 定义；sync/server 只适配运行记录、锁、容量与派发。契约见[实体与规则归属](library-requests.md#入库实体与规则归属)。

## 统一替换后的生产入口

手动、任务专用 Webhook、增量 cron、持久事件、目录轮转和整理完成全部先受理 library 请求，再经同一固定运行准入。已删除没有生产调用方的旧路径/事件独立准入及路径直跑包装；低层历史运行构造只在 `test-hooks` 编译，用来验证旧检查点和未决工作，不进入发行构建。文件修复与删除批准仍保留各自的受管选择、当前事实复核、恢复保护与共享任务锁。

模块的业务状态与资格分别由 cloud、library、organizer、media 拥有，sync/db 提供基础设施适配，jobs 管理容量与执行生命周期，server 装配 HTTP 与进程服务。新键重试使用原请求身份快照、原目录 ID 和选项，来源专属处置见[管理契约](library-requests.md#管理闭环与原目标重试)。

旧运行、暂存、未决文件意向和整理日志不会随入口清理被删除或自动转成新请求。精确映射、已观察真实实例对象和回退顺序见[原型交付方案](prototype-delivery.md)。旧六 Crate 图与旧模式入口说明仅作为历史基线；现行精确依赖仍由 workspace DAG 门禁核对。

2026-12-10 对 sync pipeline/materialize、server library/organizer 装配与共享 core 的[具名边界核查](validation/module-boundaries-2026-12-10.md)确认这些链路调用现行领域规则，保留有效适配与恢复依据；本批修正旧章节及引擎归属注释，未改变依赖边或业务资格。

2026-12-11 进一步完成[遗留说明收尾](validation/architecture-closeout-2026-12-11.md)，明确 pipeline、path_trigger 与 SyncEngine 的执行适配和历史检查点范围；旧接口仍固定 410，手动 FULL 不因运行模式取得清理资格。有效文件/数据库适配继续使用，真实记录和依赖边不变。
