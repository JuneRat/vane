# 现有数据库与恢复概览

更新日期：2026-12-11。本页记录当前本地原型的数据职责和恢复边界。详细字段、索引与原状态转移见[数据库基线](reference/database-baseline.md)；本地 R1 已增加[持久入库请求](library-requests.md#持久化恢复与数据映射)，其余目标见[重设计方案](prototype-architecture-redesign.md)。

## 现有存储范围

现有后端使用 PostgreSQL 18。本地迁移范围已经到 `0001–0039`；“核心 10 表 + 预热表”仅描述早期阶段，不是当前全部持久化内容。

| 数据分组 | 主要对象 | 保存的事实 |
| --- | --- | --- |
| 账号与凭据 | accounts、account_quota_states、account_115_identities | 账号、密文凭据与版本、冷却和绑定身份 |
| 应用与媒体配置 | application_settings、media_servers、task_media_servers、route_config_state | 设置覆盖、媒体实例、任务内容绑定和路由修订 |
| 受管目录与文件 | sync_tasks、cloud_dirs、media_files | 同步策略、远端目录观察和本地受管登记 |
| 运行与缺失处置 | sync_runs、sync_run_items、pending_deletes | 运行、页级暂存、断点与删除审批依据 |
| 事件 | account_event_sources、task_event_jobs、task_event_totals | 事件凭据/覆盖观察、待核对提示、持久请求关联和独立累计统计 |
| 预热 | task_prewarm、prewarm_targets | 预热配置、进度与新入库意向 |
| 整理 | organizer_rules、organizer_runs、organizer_executions | 规则、不可变预演与执行证据 |
| R1 持久受理 | library_clients、library_requests、sync_tasks.library_generation | 单任务调用凭据摘要、固定目标、幂等身份、请求生命周期与绑定代次 |
| 原目标重试 | library_request_retries | 新请求与原请求、任务和新幂等键的原子关系；旧请求不重写 |
| R2 节点授权 | proxy_grants、proxy_grant_servers | 独立节点凭据摘要、当前媒体范围和授权代次 |
| R2 整理占用 | organizer_task_claims、organizer_claim_scopes | 已预约任务、冻结的归档身份与范围；中断后持续保护 |
| R3 目录证据 | library_observations、library_observation_objects、library_coverage、library_missing | 单层分页事实、独立耗尽标记、覆盖缺口与逐对象缺失宽限；见[核对契约](library-reconciliation.md) |
| R3 共用清理证据 | library_cleanup_observations | FULL 与目录的原运行绑定、范围、目录 ID、完成时间；library_missing 指向同一运行 UUID |
| R3 已知子树 | library_subtree_reviews、library_subtree_members | 原父请求提名的固定范围、逐 ID 事实/时间和文件版本；归档或恢复 reset 不产生 Missing 资格，见[子树契约](library-reconciliation.md#消失目录的已知子树核对) |
| R3 整理处置 | organizer_execution_dispositions | 无在途终止或未知写入核验后的独立处置、关闭修订、journal 摘要与核验事实；保留原日志与 claims，见[处置契约](organizer-disposition.md) |
| R3 恢复准入 | recovery_admission、recovery_admission_audit | 显式恢复代次、持久保护与开放审计；见[恢复准入](recovery-admission.md) |
| 整理审计与交接 | organizer_execution_checkpoints、organizer_execution_controls、organizer_sync_completions、organizer_sync_requests | 控制记录、逐步审计、已完成归档及固定入库请求 |

R3 迁移 `0029` 扩展 `resources` 策略修订发布并为未完成整理记录增加索引。新建整理 journal 在短事务中与当前积压上限原子检查；不删除已有记录。字段与状态映射见[资源准入](resource-admission.md)。

接续路线第 5 项将账号端口、刷新规则和 quota JSON codec 归属 [cloud](cloud-access.md)。基础与探针子批没有新增迁移；0033 为 accounts 新增正整数 quota_revision，现有账号映射为 1，quota_config 实际变化与版本递增同事务提交。所有配额值、密文、Token 版本、冷却与运行记录保留；恢复保护继续拒绝旧凭据日志重放。

后续冷却观察子批沿用 0033 schema。事件持久化以逐域 GREATEST UPSERT 保留较长期限，迟到事件不能缩短当前冷却；刷新冷却与窗口独立。存储成功后确认对应内存事件，取消/失败继续保留并后台重试。显式 SQL 替换或 None 清除仍独立存在，需先停止相关调用并排空写入；观察标记不能替代该运维顺序。未确认期限尚未写入数据库时不属于备份事实，重启仅从已提交期限恢复，见[cloud 契约](cloud-access.md#冷却取消与恢复)。

受管刷新拒绝子批同样沿用 0033。经版本确认的 `40140117` 用单条 UPSERT 原子延长 refresh_cooldown_until 和 sync_cooldown_until，不触碰 playback_cooldown_until、window_snapshot 或 accounts；约束或存储失败会回滚两个期限。配对意向由 Token 服务拥有，通用同步冷却刷库不能提前写其中一列；未提交意向继续按当前进程保护，备份只包含已提交期限。

账号实体与凭据端口子批没有新增迁移。`AccountRow::into_domain` 通过 cloud 入口校验配额值、quota_revision 与凭据 token_version，保留配额版本；账号插入保存已还原实体的 quota_revision，新建账号仍为 1。凭据 CAS、密文 AAD、初次授权的绝对到期时间与现有存储格式保留。非法版本或配额返回类型化错误，不能将损坏快照转成默认账号继续执行。

近期日志、部分播放观测与节点在线状态属于进程内缓存，数据库备份不包含这些观测。

R4 第五批旧 Webhook 退役与脚本迁入没有新增迁移，不转换或删除旧运行、检查点及凭据；新调用凭据仍由管理员逐任务签发，见[接入迁移](ecosystem-triggers.md#旧接口接入)。

R4 第四批迁移 `0032` 增加事件批次元数据、目标集合范围和提示请求关联；受理、成员占用与结算均保持事务原子性，旧运行不转换。规则见[事件批次契约](library-requests.md#事件批次持久受理r4-第四批)。

R4 第三批迁移 `0031` 增加任务调度代次、增量 cron 游标及请求触发元数据；游标与受理事务原子提交，旧运行不转换。规则见[增量 cron 契约](library-requests.md#增量-cron-持久受理r4-第三批)。

R4 首批迁移 `0030` 保存手动扫描模式与一次运行选项，允许固定运行使用 FULL/INCREMENTAL；旧行不转换、不删除。请求唯一性、范围及还原规则见[手动扫描契约](library-requests.md#管理手动扫描r4-首批)。

R3 media 域沿用 `media_servers`、`task_media_servers`、`task_prewarm` 和 `prewarm_targets`，没有新增迁移；配置密文、策略、进度及执行/定向快照通过领域入口还原。配置、代次/单次标记/进度重置与旧自动意向取消同事务提交，探测间隔继续保留；存储只接受受检进度并按领域终态清除单次标记。单次受理在短事务中复核任务、账号、有效启用绑定和完整快照；拒绝不改变意向。实际候选/模式选择复用相同资格查询，先过滤节流/发现期限和在途键，再按最早有效期限合并排序；检查点、节流、定向处置及等待刷新退避均复核代次。受管视频按原 ID、版本、路径和资格复核。端口、派发与事务边界见[媒体集成](media-integration.md)。

## 数据正确性要求

- 领域状态和类型由统一定义产生；外部/数据库还原经过受检构造，不绕过不变量。现有整理子系统已经使用领域 CHECK 约束，旧文档“不使用 CHECK”的早期规则不应扩大为全库禁令。
- 网盘大整数 ID 按字符串处理；业务先后关系由明确的版本和运行序列表达，不能仅凭 UUID 或时间推断。
- 数据库登记路径仍须结合当前本地对象的归属核验；保护非受管或被外部替换的文件。
- 网络读取、文件写入和远端变更与数据库事务分离；在持久化意向和回执之间发生中断时，根据实际效果恢复。
- 事件提示不等于完整变更日志；只有足够范围与完整性证据才能支撑缺失判断。
- 配置保存、路由发布和 proxy 应用状态分开表达；旧快照不能放宽当前授权。
- 整理完成记录与后续同步交接原子保存；未知副作用、审批或待恢复工作不能通过清理历史绕过。

具体版本守卫、锁和转移表见[详细业务不变量](reference/database-baseline.md#4-核心业务不变量状态转移与崩溃恢复协议)、[并发契约](reference/database-baseline.md#5-并发锁与连接守卫契约)及[整理交接](reference/database-baseline.md#15-完成归档的同步交接迁移-0022)。

## 迁移与版本边界

| 迁移区间 | 对应能力 |
| --- | --- |
| 0001–0008 | 初始实体、同步/代理增强、告警、预热、隔离、运行控制和文件目录 |
| 0009–0014 | 事件提示与批次、同步策略、定向预热、历史保留和运维观测 |
| 0015–0018 | 全局设置、真实账号身份、路由修订与日常策略覆盖 |
| 0019–0022 | 整理规则、预演、执行、控制审计及完成交接 |
| 0023（本地原型） | library 调用凭据、持久请求、任务配置代次；不自动转换旧请求或删除现有数据 |
| 0024（本地原型） | 整理新完成请求进入同一 library 队列、持久整理占用、逐 proxy 授权；不自动转换旧交接或旧全局凭据 |
| 0025（本地原型） | 来源/范围/动作策略、单层观察与轮转、受门控自动清理；完整 R3 尚未验收 |
| 0026（本地原型） | 未完成整理的显式终止、修订栅栏及审计；无 IN_FLIGHT 才解除占用，不产生完成交接 |
| 0027（本地原型） | 任务/规则永久退役、规则独立启停开关、已完成观察和整理审计明细归档；保留根与历史身份 |
| 0028（本地原型） | 旧备份恢复后的持久保护、当前绑定核验、显式开放与审计；原业务记录不由迁移改写 |
| 0029（本地原型） | 可配置网盘限流与后台容量策略发布、未完成整理索引；新建 journal 与积压检查原子提交 |
| 0030（本地原型） | 手动来源、扫描选项和幂等键；请求固定 FULL/INCREMENTAL 运行，原请求和旧运行不改写 |
| 0031（本地原型） | cron 来源及触发元数据、任务调度代次、持久游标；一任务至多一个未终结 cron 请求，固定 INCREMENTAL 根更新 |
| 0032（本地原型） | event_batch 来源、selection 范围及受检成员快照；提示与请求原子关联，固定 EVENT 运行与代次结算 |
| 0033（本地原型） | accounts 配额独立版本与递增触发器；旧账号映射为 1，旧配额值和其他事实保留，拒绝旧快照覆盖新版本 |
| 0034（本地原型） | 原目标重试关系和任务/新键唯一性；新旧请求原子关联，不重写原请求或运行 |
| 0035（本地原型） | 未决本地意向核验/处置审计；新增不可改写历史表，原文件行由明确动作和版本 CAS 结算，迁移不回填旧行 |
| 0036（本地原型） | held 代次内的同身份重新授权证明；与新凭据原子保存，不回填旧会话，不消费 pending |
| 0037（本地原型） | 凭据恢复的准备、复制尝试和完成审计；固定列/受检快照/摘要及不可改写引用，不产生文件效果 |
| 0038（本地原型） | 观察登记标记、固定已知子树与逐 ID 事实；不回填旧观察、不改写或删除真实媒体；恢复校验、归档与宽限重建见[子树契约](library-reconciliation.md#消失目录的已知子树核对) |

既有部署维护使用匹配的迁移历史和校验和，由维护身份执行迁移并授予运行权限；常驻进程使用受限身份。操作步骤见[既有升级流程](upgrade-0.4.md)。

本轮原型可以建立新的隔离开发库和数据模型，不要求继承旧表结构、旧迁移序列或旧内部格式。旧部署的维护规则不构成新模型设计约束；已有真实数据的切换仍须有明确方案，不能将“取消兼容”解释为直接删库。

持久执行格式也有独立版本：RC8 后本地整理扩展产生的 version 2 日志不能由旧 RC8 二进制读取，即使 SQL 迁移同为 0022。见[格式与恢复边界](inbox-organizer-formats.md#日志与恢复)。

## 备份与恢复

备份范围包括数据库、匹配的凭据加密材料和服务配置；媒体目录须另行保存，数据库归档不包含本地文件。后续原型已提供[数据库与凭据 `/data` 成套备份](paired-backup.md)，保留 0037 全部引用、0038 原范围/逐成员进度及原 pending/tmp、部分/完整尝试；仅数据库加密钥的旧清单不能验证非空凭据文件引用。恢复检查能够核验归档、密文、执行日志和交接依据，但不等于已经验证实际部署接管。

`verify-restore` 对 0033 之前的账号使用专用只读还原查询，在内存中按迁移约定补入配额版本 1，再经过 cloud 的受检构造；账号、配额和迁移记录原值保留。0033 及以后的库必须具备匹配的成功迁移与版本列，失败或缺失迁移、缺列及非法版本均拒绝校验。常规运行查询继续要求当前 schema，不使用恢复默认值。

- [详细备份与隔离恢复流程](reference/database-baseline.md#61-compose-在线备份与隔离恢复演练)。
- [既有版本升级与回退](upgrade-0.4.md#执行顺序)。
- [core 恢复后的 proxy 收敛](operations-p2.md#core-独立恢复后的-proxy-收敛)。
- [整理部署与恢复](inbox-organizer-deployment.md)。

恢复旧时间点不会撤销此后已经发生的文件操作、网盘变更或凭据轮换。本地 R3 已实现[显式恢复保护与写入准入](recovery-admission.md)：恢复/migrate 后、启动 core 前执行 `prepare-recovery --restore-id <本次保存的新 UUID>`，再核验和确认开放；旧 held/proof 不能代表新的还原期，不会自动识别任意手工还原。节点重新就绪仍按独立契约判断，见[恢复目标](prototype-architecture-redesign.md#9-生命周期与恢复)。

## R3 资源退役与历史归档

本地迁移 `0027` 新增任务/规则退役、规则运行开关和观察/审计明细归档标记。旧物理删除不再作为管理 API 的对象退出方式，身份、根、播放映射和恢复引用保留；恢复只读核验兼容旧格式。资格、分页、事务边界与保留策略见[专题](resource-lifecycle.md)。

整理处置快照 version=2 支持未知写入的受检观察，沿用迁移 0026 表；version=1 无在途终止仍可读取，原执行日志版本不变。内嵌 review 使用 v1 完整前后布局、v2 原文件当前位置、v3 原创建目录当前名称或 v4 原创建目录受检当前位置；还原必须从原日志重建整个允许世界并重新核对身份和范围。核验、审计与还原约束见[未知写入处置](organizer-disposition.md#未知写入的只读核验与处置)。旧二进制不能把新处置当作无在途终止，应使用配套版本恢复。

接续第 6 项 library 实体子批沿用 0001–0033，未新增 schema。`SyncTaskRow/MediaFileRow` 通过 library 的受检入口还原，预算与同步选项由同一域验证；文件类别/状态字符串不变。MOVING/WRITING、待移动路径、行版本、保护标志与运行身份继续保留，非法状态/路径返回类型化错误，不自动重置或标为成功。具体归属见[入库实体契约](library-requests.md#入库实体与规则归属)。

接续第 6 项的[library 物化子批](library-materialization.md)沿用 0001–0033：受管状态转换、统计和恢复资格改由 library 定义，db 继续实施 SQL/CAS。已有行的新远端事实只有在内容对齐与意向结算确认后提交，延迟创建保留旧事实；不需要重建 media_files 或转换现有请求/运行。


接续第 7 项迁移 `0034` 只新增 `library_request_retries` 及索引，原 0033 及更早记录保持逐列原值。新关系以 request_id 为主键、任务与新键唯一，指向原/新持久请求，不保存凭据。恢复校验复用 library 的原目标与选项规则；备份脚本按迁移存在性追加关系数量，旧备份继续按原 schema 只读核验。精确接口见[管理重试](library-requests.md#管理闭环与原目标重试)。

第 8 项入口清理不增加迁移，不删除历史运行、暂存、WRITING/MOVING 意向或整理占用。0033→0034 及旧 schema 的隔离演练、三种密钥备份还原见[交付验证](validation/redesign-delivery.md)，真实实例的数据映射和切换前置见[切换方案](prototype-delivery.md)。

迁移 `0035` 增加 `library_intent_dispositions`，以文件 ID/原版本唯一保存 epoch、任务身份、完整原文件/任务快照、账号非秘密配置与身份投影、策略摘要和受检处置。审计 UPDATE/DELETE 由触发器拒绝，不随任务或文件删除级联清理。启动与恢复校验核对原版本、合法动作、摘要和现存行；当前行仍处于结算版本时须与审计结果逐字段一致，后续正常运行可提升版本。0035 之前无表的备份保持只读可校验，已记录 0035 却丢表继续拒绝。备份清单追加审计数量并在隔离还原比较；精确行为见[本地意向恢复](recovery-admission.md#未决本地意向的逐条核验与处置)。

迁移 `0036` 只增加 `credential_recovery_authorizations` 及不可改写审计触发器，按 epoch/账号/会话及账号/版本唯一保留授权证明，没有旧数据回填或级联删除。字段包括格式版本、prepared 代次、账号、授权会话、精确凭据版本、115 用户字符串身份、密文摘要和记录时间。启动与只读恢复核对受检格式、代次引用，以及同版本当前账号的身份/会话/密文；旧 schema 无表可只读校验，已记录 0036 却丢表拒绝。备份脚本按迁移存在性追加证明数量，数量不符时不继续密钥校验。精确资格见[重新授权证明](cloud-access.md#恢复期的同身份重新授权证明)。

迁移 `0037` 新增三类独立审计，不回填旧数据：`credential_recovery_preparations` 保存原确认与固定来源；`credential_recovery_archive_attempts` 按准备/连续序号唯一保存复制引用；`credential_recovery_completions` 对准备唯一，引用最终整套完整尝试。固定列与快照/摘要逐项受检，精确 proof 和 prepared 代次仍须可还原；UPDATE/DELETE 被触发器拒绝，审计引用仅 RESTRICT，没有账号删除级联。JSONB 单行 2 MiB、读取准备 4096 个、累计快照 64 MiB，追加前同事务检查预算。原账号、配额、任务、迁移及文件保持；恢复快照和最终表锁纳入三表，未完成准备单独阻断。具体协议、旧 schema 只读边界、暂时要求配套文件核验的启动/还原保护见[持久审计契约](credential-journal-disposition.md#已接入的持久审计)。

迁移 `0039` 将完整目录观察映射为同 UUID 的 `library_cleanup_observations`，原 `library_missing` 的对象、代次、首次时间、计数和最后观察 UUID 逐列保留，外键改指共用证据；媒体、任务、凭据及历史运行不回写。新的低层 FULL 从运行开始冻结绑定，完整且物化对齐后发布完成时间。缺失资格仍需至少两个独立观察、24 小时、原 ID 查询及双预算；旧 missing_scans 只保留历史还原值，旧推进函数已移除。

备份在同一 export snapshot 记录 0039 库存，drill 从还原后的迁移判断，遗漏或不匹配拒绝；只读恢复同时核对原运行/请求范围、目录 ID、完成时间及宽限引用。恢复开放保留证据历史并清空派生宽限，因此旧冻结记录不能越过恢复 reset。运行保留保护仍有宽限或审批引用的原运行；无引用的证据可随原运行审计一并退出。契约见[共用清理门控](library-reconciliation.md#full-与审批的共用清理门控)。


## 持久媒体刷新交接

迁移 `0040_media_refresh_intents.sql` 增加按任务/媒体实例绑定唯一的持久刷新行：原运行/请求代次、已结算/发送代次、发送时间、静默期与退避期限、最近受理/未知覆盖时间和固定结果。完成运行或审批结算与意向同事务提交，外部 HTTP 在事务外执行。外键指向现存绑定，保存仍存在的绑定保留意向，解绑退出；每绑定只保存最近结果。迁移不回填旧运行，不修改原媒体、账号、凭据或任务数据。备份在同一快照记录新表数量，旧 schema 按迁移存在性读取；业务及恢复资格见[持久刷新](media-integration.md#入库完成后的持久刷新)。
