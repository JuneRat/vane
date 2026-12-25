# 验证记录

每份记录只覆盖所列版本与环境。当前候选的缺口见[项目状态](../status.md)。区分外部 HTTP Mock、隔离容器和真实客户端的结果。

| 范围 | 证据 |
| --- | --- |
| 部署 | [事件调度与输出补偿](nas-postgres.md#事件调度与输出补偿) · [安装与首次登录](nas-postgres.md#安装与首次登录) · [Beta 7 预发布](nas-postgres.md#beta-7-预发布) · [Beta 5 预发布](nas-postgres.md#beta-5-预发布) · [Beta 4 与 511237a](nas-postgres.md) · [通知与发布](release-notification-2026-12-17.md) · [ba808dd](nas-candidate-ba808dd.md) · [旧单镜像](nas-single-image.md) · [Beta 1](#nas-beta-1) |
| 版本与迁移 | [家庭版隔离回归](#家庭版隔离回归) · [2026-12-23 UID 基线](#uid-基线与受管-strm) · [2026-12-12 新基线](current-architecture-migration-2026-12-12.md) · [本地镜像切换](local-image-switch-2026-12-11.md) · [固定候选](mainline-candidate-2026-12-11.md)（[数据](mainline-candidate-2026-12-11.json)） · [真实入库与播放](mainline-e2e-2026-12-11.md) · [早期交付](redesign-delivery.md) |
| 真实环境 | [自动归档事件核对](#自动归档事件核对) · [生活事件积压恢复](#生活事件积压恢复) · [人工反馈](manual-acceptance.md) · [客户端记录与模板](client-acceptance.md) · [媒体发现](media-discovery-prewarm-2026-12-12.md) · [节点隔离与重启](proxy-node-restart-2026-12-12.md) |
| 115 | [接口事实](../api/115.md) · [事件](../api/115-events.md) · [受控缺失样本](open115-missing-controlled-2026-12-10.json) · [接续证明](open115-missing-controlled-2026-12-10-proof.json) |
| 媒体协议 | 2026-12-23 [VidHub 实机续播](../api/emby.md#vidhub-实机续播对照) · [10 部随机分组](../api/emby.md#vidhub-随机分组续播试验) · [115 分段对照](../api/115.md#缓存直链短时拒绝对照) · 真实 115 直放 [Emby](../api/emby.md#真实-115-直放与续播) · [Jellyfin](../api/jellyfin.md#真实-115-直放与续播) · 模拟片源续播对照 [Emby](../api/emby.md#41030-续播对照) · [Jellyfin](../api/jellyfin.md#1240-续播对照) · [Emby 与双端预热](../api/emby.md) · [Jellyfin](../api/jellyfin.md) |
| 目录核对 | [轮转](library-rotation-verification-2026-12-11.md) · [子树](library-subtree-reconciliation-2026-12-10.md) · [清理门控](library-cleanup-unification-2026-12-11.md) · [子树恢复](recovery-library-subtree-candidate-2026-12-10.md) · [清理恢复](recovery-library-cleanup-candidate-2026-12-11.md) |
| 整理 | [真实 KEEP](organizer-live-handoff-2026-12-12.md) · [多视频与字幕](organizer-multi-video-handoff-2026-12-12.md) · [双媒体刷新](organizer-library-media-handoff-2026-12-12.md) · [AI 命名](organizer-ai-naming-2026-12-12.md) · [兼容修复](organizer-ai-compatibility-2026-12-12.md) |
| 容量 | [基线与失败样本](capacity-baseline.md) · [当前架构](capacity-current-2026-12-12.md) · [物化准备](materialization-performance-2026-12-12.md) · [吞吐](materialization-throughput-2026-12-12.md) · [查询与短窗](backend-queries-2026-12-14.md) · [调度复测](scheduled-playback-2026-12-14.md) · [原始 JSON](evidence) |

## 生活事件积压恢复

2026-12-24（北京时间），本地 `vane-115-lab`，OrbStack、PostgreSQL 18、真实 115 事件源。只更新 Vane 测试应用，旧镜像 `vane:lab-8370840`，新镜像 `vane:lab-0c2c2c857fb0`（`47dc804-dirty` 工作区，镜像 ID 前缀 `6b2c82583dec`）。停服导出数据库，配对保存数据卷、媒体副本和旧版备份工具。旧镜像恢复演练通过；在另一无外网的临时库中还原同一份备份，新镜像迁移和 `verify-restore` 均通过。实例从 2026122304 升至 [2026122402](../database.md#迁移与版本边界)。

- 停服前后按工作 ID 与代次核对。19:57 启动时 44 条待处理、4 条待复核。旧复核批次未取消，新的事件批次自动领取全部 44 条，受理至同步运行结束约 19.7 秒。检查到的 18 个目录均在任务范围外，目录列举 0 次，媒体记录无增删改。
- 同步运行 `COMPLETED`，事件请求 `needs_review / incomplete`。其中 10 条删除事件和 2 条目录移动事件无法可靠确定当前位置。按[批次结算逻辑](../../crates/vane-db/src/repos/library_events.rs)，其余 32 条也进入复核。最终 0 条待处理、48 条待复核。验证了旧复核批次不再占用处理名额，未验证异常批次内逐对象独立结算。
- 自动归档规则为 0，整理执行仍为 6 次，未触发新的整理、重试或人工确认。该批不覆盖库内新增、自动归档写入与媒体刷新。

同日 20:09，原实例从 `vane:lab-0c2c2c857fb0` 升至 `vane:lab-8f847fa9d03f`（镜像 ID 前缀 `3c1f1be229db`）。再次停服备份数据库、数据卷和媒体，新旧镜像隔离恢复验证均通过，数据库版本仍为 `2026122402`。

- 对照停服快照和原两批成员，按工作 ID 与代次确认 48 条待复核事件。通过管理接口一次提交 `retry`，48 条各增加一个代次，未跳过。提交至结算约 74.6 秒，其中批次受理至同步结束约 20.5 秒。19 个目录均在任务范围外，目录列举 0 次。
- 同一批请求为 `needs_review / incomplete`，同步运行 `COMPLETED`。逐对象比对新旧证据，16 条新建目录、17 条文件移动独立结算。12 条删除（11 个文件、1 个目录）和 3 条目录移动仍无法确认当前位置，保留 `MANUAL_REVIEW`。待处理和在途均为 0。未人工消除复核，未新增整理执行，媒体记录无增删改。本次只验证范围外对象与未知位置混合批次。

同日 20:35，原实例从 `vane:lab-8f847fa9d03f` 升至 `vane:lab-cf540f8a363e`（镜像 ID 前缀 `b94c34987e16`）。停服备份数据库、数据卷及媒体，导出文件哈希校验、新旧镜像隔离恢复均通过。数据库版本仍为 `2026122402`。

- 比对原批次、停服备份和升级后队列，确认剩余 15 条工作 ID 和代次一致，完整快照中每个对象仅有一条删除记录。一次 `retry` 受理 15 条，跳过 0 条。约 10.8 秒后，11 条文件删除、1 条目录删除及 3 条旧目录移动均按[已核验的库外回收](../../crates/vane-db/src/repos/events/recycled.rs)结算。旧移动线索更新为同一对象后续的删除，15 条各增加一个代次，均与快照一致。
- 原 48 条工作均已结算，历史批次仍保留 `needs_review / incomplete`。未新增入库请求、同步运行或整理执行，15 个媒体文件与备份逐字节一致。此次未测试外部删除、恢复或库内删除。

## 生活事件与控制台空闲采样

2026-12-24 北京时间，`vane-115-lab` 从 `vane:lab-624cd9fde561` 升级至 `vane:lab-71fa3c6bb274`，数据库仍为 2026122402。停服备份并用两个镜像分别在断网临时库验证恢复。23:41 核对 6 条整理执行记录的状态和更新时间、77 条事件的代次和结算关联均未变化，无待处理或待复核事件。

控制台关闭时分别采样约 183 秒，每 30 秒读取容器 CPU 及 PostgreSQL 累计统计。每分钟数据库事务约 57.8 → 48.8，用户表顺序和索引扫描约 68.0 → 62.8，应用 CPU 时间约 165 → 161 毫秒。统计含采样和健康检查，扫描数不等于 SQL 条数。两个窗口都发生两轮采集，排定间隔 60 秒，实际约 90 秒。按要求提前结束，未实测 2、5 分钟档。独立浏览器访问本机概览，排除首次加载，4 个接口刷新间隔从 10 秒变为 30 秒。

2026-12-25 北京时间，`vane-115-lab` 从 `71fa3c6bb274` 升至 `0df09cb`，数据库从 2026122402 升至 2026122501。仅停 Vane，配对备份数据库、数据卷、配置和媒体，断网临时库通过旧版恢复及新版迁移校验。升级后应用健康，其他三个容器未更换，15 个媒体文件、管理密码文件和主密钥均与备份一致。

沿用每 30 秒采样口径。10:39:24 和 10:44:15 起各测 180 秒，数据库事务每分钟 44.3 → 66.0，用户表扫描 72.3 → 80.3，期间分别轮询 1、2 次。旧版窗口与镜像构建重叠，新版窗口包含启动初期。另取构建结束后旧版 90 秒和新版最后 90 秒对照，分别轮询 0、1 次，事务每分钟 35.9 → 50.1，扫描 60.6 → 74.1，应用 CPU 时间约 129 → 101 毫秒。两版轮询档位不同，不能据此推断同档长期收益。

旧版排定 300 秒，实际约 330 秒。新版保留下一次到期时间，重启后重新累计空闲时长，10:44:39 和 10:46:09 采集成功，排定 60 秒，实际约 90 秒。无缺口、积压或待复核事件。77 条事件、131 条入库请求、131 次同步和 6 次整理执行的核对结果未变。未主动触发整理或同步。实例未启用自动收件箱，未现场验证新增事件触发、目录轮转原到期点及新版 120、300 秒档。

## 首次配置与播放核对

2026-12-25，macOS OrbStack。四个隔离版本按 ID 对照媒体库、挂载路径和定向刷新，详见 [Emby](../api/emby.md#指定库路径与刷新核对) 和 [Jellyfin](../api/jellyfin.md#指定库路径与刷新核对)。另用 `vane-115-lab` 既有样片核对 [Emby 4.10](../api/emby.md#既有样片用户令牌复查) 和 [Jellyfin 12.4](../api/jellyfin.md#既有样片用户令牌复查) 的用户令牌、片头及续播位置解码和低码率取源。未升级实例、扫描、整理或向服务器上报播放进度。此结果只覆盖已部署的播放链路，不作为第三阶段从空实例到目标 NAS 实体客户端的完整验收。首次扫描耗时、同片双库新收录、客户端声画与字幕切换仍待验。

2026-12-25 北京时间，`vane-115-lab` 从 `0df09cb` 升至 `901ea9f`，实测发现绑定响应中的只读 `task_id` 被原样回传，首次刷新未入队。修复保存绑定及刷新请求后切换至 `657d805`。两次均停应用配对备份，分别用切换前后镜像在隔离库恢复通过，数据库保持 2026122501。其他三个容器未更换。

实际管理页按路径唯一匹配两个已绑定目标。未解除绑定，在无新文件时分别点击「刷新目标媒体库」。两次均为 202，观察到 Emby 约 2.1 秒、Jellyfin 约 2.7 秒受理，另一实例代次和回执均未改变。复查两端各 15 个 STRM，未测试空库首次收录。升级前后文件指纹、绑定、131 条入库请求、131 次同步、77 条事件和 6 次整理执行的核对结果未变，未触发新整理。播放结果见 [Emby](../api/emby.md#第三阶段部署复测) 和 [Jellyfin](../api/jellyfin.md#第三阶段部署复测)。Jellyfin 默认解码和低码率转码未通过。

## 播放释放与并发取源

2026-12-25，macOS OrbStack，`vane-115-lab` 仍为 `657d805`。既有样片从原续播点发起渐进式 MP4，直连和代理分别核对正常停止、取消、仅断开以及先取消旧编码再从 320 切到 640 宽度、更新进度并停止和取消。20 次转码 GET 均为 200，确认 H.264 和 AAC，控制请求均为 204。只取消编码后仍有播放状态，补发 `POST /Sessions/Playing/Stopped` 清除。测试账号播放次数各增加 6，最近播放时间变化，续播点、已观看状态不变，最终无活动播放及残留转码。分端结果见 [Emby](../api/emby.md#停止播放与转码回收) 和 [Jellyfin](../api/jellyfin.md#停止播放与转码回收)。

[115 同片并发与副本对照](../api/115.md#同片并发与副本对照)记录了两路解码、回收与事件影响。以上均未覆盖实体客户端、HLS 或持续同播。实验任务没有预热策略，不能作为后续预热优化的线上验收。

## 自动归档事件核对

2026-12-25 北京时间，macOS OrbStack，`vane-115-lab` 从 `657d805` 升至 `f0f04ae`（本地离线 dev 构建）。仅停 Vane，配对保存数据库、数据卷、配置和媒体。旧版断网恢复通过，另一断网临时库执行新版迁移和 `verify-restore` 通过。实例从 2026122501 升至 2026122502，PostgreSQL、Emby、Jellyfin 容器未更换，主密钥、管理密码文件和 15 个媒体文件指纹未变。

**自然采集**　升级前 15:03:08 成功，保留 15:08:08 的到期时间，升级后 15:08:09 自然采集成功，未报告采集缺口。15:08:30 复查仍为 77 条事件、6 次整理、9 份计划、132 条入库请求和 132 次同步。无新增请求、待处理或待复核事件，事件代次与请求关联未变。

**现场边界**　全局整理写入原已开启，只有 3 条手动策略，无自动收件箱。保持原配置，没有提交整理、同步或事件重试。6 次历史手动整理产生 31 条独立交接，全部为 `NO_MATCH`，没有整理来源的入库请求。按建目录回执与文件父 ID 配对，23 对事件关联同一请求，8 对分属不同请求。历史关联不足以认定重复入库。4 条历史请求仍标为待复核，当前无待复核事件。

**只读回放**　用新版还原 6 份已完成执行的原计划并校验摘要。仅在内存中模拟收件箱，统一采用 KEEP（原有 5 份为 DELETE），沿用历史目录条目和目标占用。用 [CompleteScan](../../crates/vane-organizer/src/observation.rs) 建立顶层基线，并对照两次相同读取的[自动选择](../../crates/vane-organizer/src/execution.rs)。31 项全部设为存量时选中 0 项，每批仅最后一项设为新增时保护 25 项、选中 6 项。空基线时选中 31 项，对应 31 条真实移动或改名事件。没有向网盘发送命令。

**去重回放**　在无外网的备份恢复库中用临时表模拟完整事件快照、任务覆盖、成功交接与受管文件记录。保留真实事件、建目录回执和源文件指纹，调用 [organizer_coverage 的 SQL](../../crates/vane-db/src/repos/events.rs)。无匹配或入库不完整时结算 0 条。文件指纹错误时仅结算 31 条建目录事件。证据齐全时结算 31 条建目录和 31 条文件事件，重复运行新增 0 条。15 条删除事件始终未被该查询结算。事务回滚并销毁临时库。未验证真实新增文件触发的自动写入及成功入库后去重。

## 手动原地改名与入库核对

2026-12-25 北京时间，macOS OrbStack，`vane-115-lab` 从 `f0f04ae` 升至 `d419544`（本地离线 dev 构建）。仅停 Vane，配对备份数据库、数据卷、配置和媒体。旧版断网恢复、新版断网迁移及恢复验证均通过。实例从 2026122502 升至 2026122504，9 条迁移成功，单层入库与可选目标约束均已验证。PostgreSQL、Emby、Jellyfin 容器未更换，主密钥、管理密码文件和 15 个受管 STRM 指纹未变。

**实例只读预览**　全局整理写入原已开启，仅 3 条手动策略，无自动收件箱。15 个库内目录和 1 个视频使用保留策略时均无需改名，另两条策略未匹配。临时附加后缀的实时预览返回 15 个目录改名，不包含子项。原策略核对目录草稿可执行 0 项。对视频使用配置删除的策略并临时修正名称，实时预览和服务端草稿一致，父目录不变，强制 KEEP，无清理步骤。未保存策略，未执行改名或触发同步。15:56:53 复核，仍为 6 次整理、9 份计划、132 条入库请求、132 次同步、77 条事件，待处理及待复核事件均为 0。原有 4 条待复核入库请求未变。31 条历史交接均为 NO_MATCH，无真实整理来源入库请求。

**隔离验证**　临时 PostgreSQL 与模拟网盘的 4 个原地改名用例通过，覆盖同级占名、同步根 STRM 和字幕、改名子树与非受管文件保护、回执丢失后恢复不重发。在另一断网恢复库，用已有媒体和父目录身份构造 15 条文件及 15 条目录改名事件和对应交接，在临时表运行 [organizer_coverage 查询](../../crates/vane-db/src/repos/events.rs)。入库不完整、改名 ID 不符或事件晚于入库时均结算 0 条。文件指纹不符时仅结算 15 条目录事件。证据完整时结算 30 条，重复执行新增 0 条。已回滚并清理临时库。真实网盘改名、实际事件到达及其后续落盘未验。

## UID 基线与受管 STRM

2026-12-23，在 `bfa7a91` 上开发，macOS arm64、OrbStack、隔离 PostgreSQL 18，网盘与媒体 HTTP 使用离线 Mock。仅适用于 [2026122301 基线](../database.md#迁移与版本边界)。现有发布版、NAS 和网盘源文件未切换。

| 检查 | 可复测证据 |
| --- | --- |
| 建库与拒绝 | [pg_integration](../../crates/vane-db/tests/pg_integration.rs) 以 16 个并发调用初始化同一空库并复验迁移历史。模拟旧版本后明确拒绝，账号密文、版本、配额未变。无关表保留原值且未创建迁移表。失败标记、校验和异常时拒绝，逐行比对历史不变 |
| 身份 | 同一测试集的 `concurrent_scans_pin_one_exact_uid_and_reject_stale_reauthorization` 用带前导零的 32 位 UID 并发注册，只留一条账号记录。重放原会话幂等，换号不改密文，迟到版本被拒 |
| 输出与取链 | [多输出](../../crates/vane-server/tests/pg_admin/library.rs) 对照同一来源两个输出的字节与登记。[改址测试](../../crates/vane-library-adapter/src/strm_migrate.rs) 核对预览后变更、异号、旧格式、符号链接与重复执行的修改时间。[解析测试](../../crates/vane-server/tests/pg_server.rs) 在同键、同 UA 下分别取链，未知 UID 未调用驱动，账号要求重新授权后缓存不可用 |
| 恢复 | [受限角色](../../crates/vane-server/tests/pg_runtime_role.rs) 与 [快照恢复](../../crates/vane-server/tests/pg_restore_snapshot.rs) 传入独立容器名运行。实际 pg_dump、pg_restore 后重新授权，原密钥通过、错误密钥被拒，按恢复的 UID 和任务查得原文件 ID。配置、未决请求、退役登记及恢复保护随快照验证 |

截至 `960cc67`，格式、Clippy、工作区默认测试（715 项）和依赖门禁通过。`--ignored` 报告 433 项通过，其中 5 项在主进程缺少专用环境时直接返回。密码子测试由父测试实际调用，两个恢复用例和三种密钥模式的 Compose 备份演练均单独提供环境执行通过。真实媒体授权用例缺少设备配置，未执行。浏览器端到端使用真实后端和模拟外部服务。

Docker Hub 获取构建组件及基础镜像元数据超时。隔离演练使用 Rust 的 `x86_64-unknown-linux-musl` 目标交叉编译，以本地 `vane:0.5.0-beta.1-1aa80c5` 的 Linux 运行层为基础，换入本次程序、入口脚本和运行配置。临时镜像的 revision 取开发补丁内容摘要，不代表发布提交。设置测试镜像后，Python 部署测试 100 项全部通过，含内置 PostgreSQL、外接库与双角色部署演练。未验证标准多阶段构建或多架构发布。

第一阶段仍使用任务退役字段、按媒体实例的 Host 与 CIDR、独立代理及其授权表。此批未验证脱离任务取链、旧库升级、真实扫码或真实媒体客户端。

### 仅文件密钥复验

2026-12-23，在 `960cc67` 上改为仅支持[自动生成的文件密钥](../deployment.md#备份前提)。沿用上述隔离环境和本地运行层，重新编译程序。工作区默认测试 712 项、前端测试 128 项、部署测试 100 项通过。另行运行浏览器端到端、受限角色、快照恢复和 [Compose 备份演练](../../crates/vane-server/tests/backup_drill.rs)。原文件可恢复凭据，错误密钥被拒，已绑定的库缺少密钥时启动失败且未生成新文件。未切换 NAS 或发布镜像。

## 播放与同步解耦

2026-12-23，在 e496b8e 上开发，使用 [2026122302 空库基线](../database.md#迁移与版本边界)、macOS arm64、OrbStack 和隔离 PostgreSQL 18。外部 HTTP 使用离线模拟，未连接真实 NAS、115 或家庭媒体服务器。

- [浏览器端到端](../../web/tests/real-backend.e2e.mjs) 通过真实后端验证解绑前后均单跳 302 到模拟 CDN，缺失、无效及无权的用户凭据不能取链。[内部解析](../../crates/vane-proxy/tests/p_route.rs) 覆盖两种监听、直连来源及撤销。
- [删除保护](../../crates/vane-server/tests/pg_admin/lifecycle.rs) 覆盖删除与入库竞争、回滚、停止并删除及目录别名。[完整扫描](../../crates/vane-server/tests/pg_admin/library.rs) 验证新任务接管旧 STRM 时字节与修改时间均未变化。
- [受限角色](../../crates/vane-server/tests/pg_runtime_role.rs) 和 [快照恢复](../../crates/vane-server/tests/pg_restore_snapshot.rs) 使用独立容器运行，验证新库初始化、恢复后内置路由与证据保留。未验证跨版本升级。

- [文件密钥备份](../../crates/vane-server/tests/backup_drill.rs) 使用本地 Linux 运行层与本阶段交叉编译的程序，在隔离 Compose 项目中完成。恢复后比对包含全局内部解析来源的设置、UID、路由版本及业务记录。未发布镜像。

格式、Clippy、工作区默认测试 680 项和容量夹具编译通过。部署测试 100 项通过。前端全量 126 项通过，随后对归档展示和日志提示做了定向复测。数据库分别运行了 33 项仓储测试、管理端回归及 5 项服务端测试，管理端首轮的 4 个失败用例修正后逐项复验通过。本次未执行容量压测或全部忽略测试。

## 家庭首次同步

2026-12-23，在 0b4636e 上开发，macOS arm64、Playwright Chromium、OrbStack 隔离 PostgreSQL 18。此次仅做本地和隔离回归。

- [控制台测试](../../web/tests/console.test.mjs) 覆盖扫码授权后返回首页、无媒体服务器的四步向导、目录自检、来源网段提示、显式发起扫描、附属文件预设、结果计数与重试。类型检查、静态检查、构建和全量 126 项测试通过，补充计数断言后定向复验通过。核对了 390 像素宽度的首页和运行详情。
- [真实后端浏览器测试](../../web/tests/real-backend.e2e.mjs) 在已有模拟媒体实例的情况下，先验证任务无绑定并完成扫描，再绑定、试播和解绑。网盘、Emby 与 CDN 使用本地模拟。内置代理 80 项测试通过，覆盖 Emby 与 Jellyfin 协议、权限和取源校验。
- 未接触目标 NAS 或实际网盘。真实扫码、双端实际收录、直连及 Caddy 反代下的拖动、字幕、转码与权限拒绝仍待按[客户端验收模板](client-acceptance.md#完整验收模板)核验。

## 家庭版隔离回归

2026-12-23，基于 `c0081ee`，macOS arm64、OrbStack、隔离 PostgreSQL 18.7、Playwright Chromium。网盘、媒体服务器和 CDN 均使用本地模拟。

| 检查 | 复测结果 |
| --- | --- |
| [停用、删除与空库重装](../../crates/vane-server/tests/browser_e2e.rs) | 不填路径映射。停用、删除任务后原 STRM 内容和修改时间不变。保留媒体目录和解析地址，换用空库与全新数据目录，模拟同 UID 再次扫码并重配 Emby，未重建同步任务。三个阶段分别更换请求 UA，内部解析和代理均返回直达模拟 CDN 的 302 |
| [双端路由](../../crates/vane-proxy/tests/proxy.rs) | 同一代理同时接入 Emby 和 Jellyfin，分别使用双域名单端口、无域名双端口。两端直放同一 STRM，HLS 播放列表来自各自上游。另测条目不可见、用户禁用、播放与下载权限独立判定 |
| [可信来源](../../crates/vane-proxy/tests/p_route.rs)与[账号撤权](../../crates/vane-server/tests/resolver.rs) | 两个内部解析入口按直连来源重新校验，转发头不能代替可信来源。账号停用后迟到的取链结果不能交给客户端 |
| [旧接口](../../crates/vane-server/tests/pg_admin/sessions.rs)与[同目录重建](../../crates/vane-server/tests/pg_admin/library.rs) | 管理员会话访问节点授权和旧代理快照、取链、日志、用量接口均为 404。删除后新任务接管同一目录，原 STRM 内容与修改时间不变 |
| [部署](../../deploy/tests/test_nas.py)与[文件密钥恢复](../../crates/vane-server/tests/backup_drill.rs) | 标准 Dockerfile 构建 Linux arm64 镜像并核对 revision。独立 Compose 项目验证内置库、外接库、受限角色与卷重建。使用自动生成的文件密钥恢复账号、全局设置和业务记录，核对清理证据与宽限期。另在隔离库运行[快照恢复](../../crates/vane-server/tests/pg_restore_snapshot.rs)和[角色演练](../../crates/vane-server/tests/pg_runtime_role.rs) |

格式、Clippy、Rust 默认测试 681 项、Web 类型检查、静态检查、构建和 126 项前端测试通过，`web/dist` 无差异。部署测试 104 项通过，无跳过。数据库首轮与镜像编译并行，管理端 283/285 通过。超预算冻结和外来文件保护两项在 15 秒等待结束时仍为 `Running`，串行复测均通过。构建结束后用 6 个线程重跑管理端，285/285 通过。未调整测试时限或生产逻辑。工作区默认忽略的 431 项分批回归通过，角色、恢复和备份用例均提供了专用环境。

未连接目标 NAS，未实际扫码、发布或验证真实客户端。直连和 Caddy 反代下的收录、拖动、字幕、转码与权限拒绝仍待[实机验收](client-acceptance.md#完整验收模板)。

## 恢复演练

2026-12-10 旧基线的隔离验证，供核对故障边界。当前恢复以[部署与维护](../deployment.md#隔离恢复)为准。

- [成套备份](recovery-paired-backup-2026-12-10.md) · [凭据还原](recovery-paired-restore-2026-12-10.md) · [媒体根恢复](recovery-paired-media-2026-12-10.md) · [还原身份](recovery-restore-identity-2026-12-10.md) · [根身份](recovery-root-identity-2026-12-10.md)
- [本地意向](recovery-local-intents-2026-12-10.md) · [父路径阻挡](recovery-parent-obstacles-2026-12-10.md) · [凭据日志执行与结算](recovery-credential-execution-2026-12-10.md) · [文件核验](recovery-credential-catalogue-2026-12-10.md)
- 未知写入的固定候选矩阵涵盖[文件位置](recovery-current-location-candidate-2026-12-10.md)、[目录名](recovery-current-directory-candidate-2026-12-10.md)、[目录位置](recovery-current-directory-location-candidate-2026-12-10.md)和[非空目录](recovery-current-directory-contents-candidate-2026-12-10.md)。

## 阶段回归

2026-12-09 至 11 日的模块迁移、请求调度和处置界面回归保存在 [Git 快照](https://github.com/JuneRat/vane/tree/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation)。其中[等待后准入](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/redesign-cloud-wait.md)首次 4/5，因夹具在同一观察冻结触发过期保护，改为后续观察后 5/5。阶段通过数不累计为当前版本验收。

## NAS Beta 1

2026-12-14，源码 `1aa80c5`，macOS arm64、OrbStack、Compose 5.5.0，目标 linux/amd64。因 Rust 镜像层下载缓慢停止完整多阶段构建，改用 Rust 1.98.1 的 x86_64-unknown-linux-musl 目标交叉编译。首次链接缺少 ring 和 blake3 符号，显式链接本次编译的两个依赖的目标文件后通过，沿用 Dockerfile 的 Debian 运行阶段。

按当时的飞牛模板在临时项目执行初始化，重复执行被拒。移除端口映射、关闭外网、缩短数据库健康检查间隔。空 PostgreSQL 18 仅有成功基线 2026121201，运行角色非超级用户。检查主密钥存在、Movies 和 TV 可写、版本及健康状态，保留卷强制重建后再次健康。临时项目及卷已清理。未连接 NAS、Emby 或 115。

离线包 `vane-0.5.0-beta.1-amd64.tar.gz` 的 SHA-256 为 `d0673c57621a204270b762dc067c2e5f9a559aa6c0579bfd3f0ce875c9f2b1ca`。本机导出及重新加载通过，Vane 和 PostgreSQL 镜像 ID 前缀分别为 `b45eb960c7f4`、`21972f924ebc`。
