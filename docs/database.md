# 数据库与数据模型

PostgreSQL 15+（默认 Compose 模板使用 PostgreSQL 18），使用[嵌入迁移](#迁移与版本边界)。SQL 默认值与触发器采用内置 `gen_random_uuid()`，应用层有序主键与代次标识使用 Rust `Uuid::now_v7()` 生成。

## 部署与数据库身份

两种 [NAS 模板](deployment.md#单文件-compose) 共用 PostgreSQL 15+、嵌入迁移及非空异构库保护（`PG_TARGET`：首次初始化要求专用空库，后续检查迁移历史与关键对象）。默认容器入口按 `PUID`/`PGID`（默认 `1000`）降权，并在启动业务前自动执行 `vane migrate`（检查数据库版本 ≥ 15 并应用待执行迁移）；直接运行 `verify-restore`、`prepare-recovery`、`reset-password` 等维护命令不触发自动迁移。外部 PG 的备份与还原由 [pgtools 客户端](deployment.md#停服备份) 通过同一 `VANE_DATABASE_URL` 完成。

需要最小权限双角色隔离的加固部署可使用根目录 [docker-compose.yml](../docker-compose.yml)（或手动执行一次 `vane migrate` 配合 `VANE_PG_RUNTIME_PASSWORD` / `VANE_PG_EXISTING_ROLE`，并在业务容器设置 `VANE_SKIP_MIGRATE=1`）：维护身份负责建表与授权，常驻运行角色仅获授 `public` 业务表读写、序列和函数权限，且被撤回 `_sqlx_migrations` 写权限与 `master_key_check` 改删权限。运行角色可新增身份，已有身份行只允许更新授权会话和时间戳。

应用查询池每次新建连接先取得共享维护锁，PG 重启后重连同样执行。离线准备恢复使用独占锁。应用运行时不要执行恢复，维护开始前仍须停掉所有 core/all 进程。

## 主密钥与目录身份绑定

基线在 `sync_tasks` 上维护 `local_root_dev`、`local_root_ino`，以规范十进制字符串保存无符号 64 位值。两列同时为空表示尚未确认。登记时在事务外核对目录，在全局根锁内复核完整登记快照。删除事务提交后才释放原身份。日常维护暂停/继续不修改目录身份绑定；执行显式备份恢复确认（`admit`）时才重新校验并原子写入确认的目录身份。

基线包含单行表 `master_key_check`。core/all 首次启动生成随机标识，用主密钥和专用行 AAD 封装固定校验值。并发插入冲突后读取并验证胜出的记录。运行角色不能更新或删除该行。后续启动先核验再恢复业务。只读恢复不补写记录，缺失、损坏或密钥不符均失败。详见[成套备份](deployment.md#备份前提)。

## 同步目录释放

删除持有任务会话锁，在短事务中取得入库受理与根登记锁，锁定任务行并复核代次和依赖。按外键顺序释放可清理的观察、请求、调用凭据与索引，路由修订随事务提交。停止请求先单独提交 stop_token 和取消标记，阻止新运行、入库和凭据签发，配置编辑使该停止令牌失效。删除失败不会释放目录。

已结算的整理交接保留原任务、运行标识、绑定哈希和终态 archived_result，生成列 live_task_id、live_run_id 只对未归档交接施加外键。整理完成事实、规则退役和未决处置保护保持不变。

## 整理通知

基线通过视图 `organizer_alert_conditions` 汇总仍需处理的执行。`organizer_alerts` 按执行 ID 保存最近一轮领取、投递结果与累计轮次，受执行外键约束。并发领取使用条件更新，回执须匹配领取期限。行为见[整理异常通知](features.md#通知)。

## 多目标映射

基线将账号与远端根的唯一性限定到主任务。独立输出通过 `sync_tasks.source_task_id` 和账号、远端 ID、路径的复合外键绑定来源；当主任务分发因目标任务锁忙碌、挂载暂时不可用或瞬态 I/O 失败未完成该输出时，持久化标记 `sync_tasks.needs_output_catchup = true`。失败范围保存在同一行的 `catchup_dirs`，按相对路径保存目录 ID。已标记但范围为空时须人工核对。调度器在同一事务创建单层只增请求并移交对应目录。`catchup_at` 防止旧全量结果覆盖新的失败。每个目标与 `sync_runs.source_run_id` 的组合至多登记一次。来源历史可独立清理。各输出保存真实网盘键，解析在已核验 UID 对应账号内匹配当前受管文件及授权范围。运行规则见[多目标输出](features.md#受管文件与多目标输出)。

## 当前持久模型

| 业务 | 主要持久内容 |
| --- | --- |
| cloud | accounts、账号 115 身份、配额/冷却与授权会话 |
| library | sync_tasks 当前绑定与策略、library_requests、cron/事件/重试身份、sync_runs 与分页暂存、cloud_dirs、media_files、观察/覆盖/缺失与子树核验 |
| organizer | 规则、事件检查（`organizer_checks`）、自动观察与执行快照、当前执行日志、控制/处置、目录占用、完成事实、告警与可靠入库交接 |
| media | 媒体实例、任务绑定、持久刷新意向、预热策略/进度与逐视频发现目标 |
| 管理与播放 | 全局 NAS 取源列表、维护暂停与恢复模式开关（`recovery_admission`，区分 `maintenance` 与 `recovery`）、主密钥校验（`master_key_check`）、配置修订、运行历史、告警和有界观测 |

`organizer_checks` 按规则保存事件到期时间、规则版本和稳定摘要。同版规则等待期间的新事件保留摘要与较早的到期时间。检查开始即消费摘要，检查过程中新事件会取消本次准入。按作品分批时将最新完整快照、执行日志和下次观察时间一并提交。仅检查中断后使用 `next_check` 和 `attempts` 有限重试。分权限持久化 API 密钥（仅保存 BLAKE3 摘要与权限范围）存入 `application_settings.api_keys`（见[管理会话](features.md#管理会话)）。

持久行经所属域受检构造还原，非法枚举、ID、状态、版本或配额不能变成默认实体。账号状态归 cloud，入库运行和审批状态归 library，SQL 约束与领域 wire 值由测试核对。

media_files 保存当前受管身份、远端与本地路径、强指纹、状态、row_version 和最近确认。旧 missing_scans 与 last_missing_run_seq 已删除，缺失进度只在 library_missing 中保存并引用 library_cleanup_observations 的有效观察。管理 API 与控制台不再展示旧连续缺失扫描字段。

基线中的 `sync_tasks.cron_expr` 保留为闲置列，任务仓储不读写它，已有值不参与调度。旧增量计划和游标仅为历史请求与恢复校验保留，不再触发新请求。

## 预热状态

创建同步任务时在同一事务插入 `task_prewarm` 策略。历史任务缺少策略行时保持关闭。`state.automatic` 保存当前策略下自动补齐和跳过的累计数，结算时校验策略代次，删除目标与计数更新原子完成。手动和定时检查点保留这组计数。一次性存量补热的 `state.backfill` 累计已结束批次，当前批次沿用原游标和计数。

[2026122505_prewarm_source.sql](../crates/vane-db/migrations/2026122505_prewarm_source.sql) 为 `prewarm_targets` 增加可空的 `source_version`。普通目标为空，换源时在提交媒体登记的同一语句中写入该次登记版本，清空旧刷新时间、发现偏移和失败次数。后续普通扫描不改变这个值。结算、失败和延期均核对换源版本，避免旧探测覆盖后来的换源。

`prewarm_targets.next_attempt_at = 'infinity'` 表示自动重试已耗尽，派发与积压统计排除这些目标。手动重试只重置失败目标的尝试次数、发现偏移和下次尝试时间。操作入口见[媒体刷新与预热](features.md#媒体刷新与预热)。

## 事务与恢复不变量

- 一请求一逻辑运行，同 UUID、固定目标和配置代次，不同请求不得借用暂停运行。
- 运行分页将文件暂存、该页的 cloud_dirs 目录观察和检查点放入同一短事务，归属和序号取自运行行。并发遍历提交后才公布内存游标，失败或中断可从上一页重试。固定目录观察的分页同样原子提交。物化和外部 HTTP 在事务外进行。
- 当前子树检查点保存版本 1、固定路径和目录 ID，旧无身份或无版本检查点不再读取。
- `organizer_executions.state_json.steps` 沿用逐对象步骤及原索引。一次派发将连续可合并的步骤一起标记为 `IN_FLIGHT`，普通中间批次收到成功回执后记为 `RECEIVED`，可据此继续按 ID 派发，但不能交接入库。核验边界处保留最后一批的 `IN_FLIGHT` 和回执，统一验证成功后把相应步骤一起置为 `VERIFIED`。旧的单项派发仍按单项核对。见[执行与核验](features.md#执行与核验)。
- 自动收件箱的 `config_json.inbox_baseline` 记录服务端核对的顶层 ID 和该收件箱的授权版本。旧规则无此字段，需重新核对。自动执行快照保留排除范围供恢复与核验，手动核对不排除存量。
- 手动整理在确认通过后将 `organizer_runs` 快照、`organizer_executions` 初始账本及相关目录和任务占用写入同一事务。任何一步失败都不留下单独快照。自动复查仍复用已保存的观察记录。历史替代标记继续阻止旧计划执行。
- 整理完成事实与持久入库请求同事务，入库结算与媒体刷新意向同事务。效果成功和下游结果分别表达。
- 凭据 CAS、unknown effects、不可变审计、受管文件强指纹与账号状态校验持续受保护。
- 恢复开放会清空派生缺失进度并保留观察审计，不允许旧观察直接越过新的宽限。

## 迁移与版本边界

开发版基线使用 [2026122302_current.sql](../crates/vane-db/migrations/2026122302_current.sql)，已合入输出补偿及恢复模式。初始化在会话锁内复查目标。移除任务退役、逐实例解析和节点授权表。内部取源模式与来源列表随 `application_settings.nas_address` 版本一起更新。模式追加在来源列表之后，旧记录按[原有来源权限](features.md#播放与隔离)还原。

`application_settings.open115_default_limits` 保存新账号限速，行 ID 用于并发版本核对。首次授权在创建账号的事务中读取并校验限额，写入独立的 `accounts.quota_config`。后续凭据轮换不读取默认值。

`account_115_identities` 以账号为主键，`user_id` 唯一并保留 1–32 位 ASCII 数字原文。扫码先在事务外核验身份，再原子保存凭据和 UID。并发新建按 UID 串行，更新检查原身份和凭据版本，重复提交同一授权会话不重复写入。

[2026122303_manual_organizer.sql](../crates/vane-db/migrations/2026122303_manual_organizer.sql) 允许 `organizer_rules.source_dir_id` 和 `source_dir_path` 同时为空，表示手动策略，原有收件箱记录保持不变。手动策略的附加命名定义和默认顺序随 `config_json` 保存，预演配置记录本次实际顺序，空列表省略。预演的 `binding.manual_source_path` 与实际来源 ID 和所选条目共同进入计划摘要，规则摘要仍基于未绑定来源的策略。仅迁移入口可从历史校验匹配且来源双列仍为非空约束的 2026122302 基线执行此升级。

[2026122304_organizer_cleanup.sql](../crates/vane-db/migrations/2026122304_organizer_cleanup.sql) 放开手动策略的清理方式，仍禁止定时和自动执行，不改已有配置。允许从历史完整且手动策略约束仍在的 2026122303 升级。升级后的库需要新版本，回退须恢复升级前备份。只读校验仍要求完整当前历史。

[2026122401_organizer_events.sql](../crates/vane-db/migrations/2026122401_organizer_events.sql) 为整理检查增加两个可空时间字段，沿用已有规则与检查记录。允许从迁移历史完整、手动清理约束有效且尚无这两个字段的 2026122304 升级。

[2026122402_event_review.sql](../crates/vane-db/migrations/2026122402_event_review.sql) 将事件批次的任务唯一索引限定为 `waiting` 和 `running`。从上版升级时检查迁移历史、整理时间字段和原索引。保留待复核记录与队列中的事件，不自动确认、取消或重放异常批次。

[2026122504_optional_archive.sql](../crates/vane-db/migrations/2026122504_optional_archive.sql) 仅允许未指定追加目录与杂项回收目录的手动策略同时留空默认目标 ID 和路径。收件箱仍需独立目标。

[2026122503_organizer_rename.sql](../crates/vane-db/migrations/2026122503_organizer_rename.sql) 允许整理交接创建单层 `directory/upsert` 请求。仅原地改名的实际父目录使用该范围，空相对路径要求目录 ID 与绝对路径均等于同步根。完成快照的可选 `renamed_ids` 来自已核验的改名命令，还原时重算。普通归档保持子树约束及原有哈希。

[2026122502_organizer_policy.sql](../crates/vane-db/migrations/2026122502_organizer_policy.sql) 为 `organizer_rules` 增加可空的自引用 `policy_id`。旧收件箱保持独立。引用策略的收件箱在同一事务内保存校验后的有效配置，调度和执行仍读取本收件箱。手动改选时，`binding.target_dir_id` 和 `binding.manual_target_path` 一同进入计划摘要。旧快照省略新增字段，仍以原规则的目标恢复。升级前备份，回退需恢复对应版本的成套备份。

[2026122501_event_sync.sql](../crates/vane-db/migrations/2026122501_event_sync.sql) 增加收件箱尝试次数、事件缺口起止、输出补偿范围和事件提示索引。允许从完整的 2026122402 升级，保留已排定的稳定性复查。旧版输出缺口范围未知，不自动补扫。升级前备份，回退须恢复对应版本的成套备份。

2026-12-12 用户明确允许旧 Vane 开发数据不保留。新安装/开发切换使用新空库，更早的 schema 自动升级不受支持，迁移器和只读 verify-restore 必须核对嵌入迁移的版本、成功标记和 checksum。不能修改历史期限或状态制造通过，也不能把不完整当前表解释为空库存。

常驻进程使用受限运行身份，维护身份一次性初始化并授予业务表权限。旧开发实例的具体切换与配置范围见[交付方案](history/prototype-delivery-2026-12-12.md#当前开发基线切换2026-12-12)。该授权不包含网盘源文件、NAS Emby 或非受管文件。

## 备份与恢复

当前 [format 3 成套备份](deployment.md#备份前提)要求完整、静止、独立的 /data 快照，必须包含与数据库配对的 `master.key`。数据库 dump、全部当前库存、凭据审计引用和文件清单必须匹配，旧 schema、format 1/2 和 key-only bundle 明确拒绝。

只读恢复入口先核对精确 schema，再读取当前账号、策略、NAS 设置与入库/整理/预热配置，不执行迁移、重放或派发。实际恢复前运行 `vane prepare-recovery` 开启维护暂停，按[恢复顺序](deployment.md#恢复顺序)核对绑定后在控制台或 CLI 解除暂停。源码和镜像验证见[验证索引](validation/README.md)。

部分源码注释中的 `database.md §` 编号对应[重设计前的数据库章节](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md)，仅供历史追溯。

[2026122601_organizer_authorization.sql](../crates/vane-db/migrations/2026122601_organizer_authorization.sql) 停用旧自动收件箱，清除其基线和全局授权记录。旧 `organizer_runs.scoped_authorization` 默认为假，允许查阅及显式终止，禁止提交和恢复。新快照由准入流程显式标记，自动归档还需匹配收件箱自己的授权版本、保护范围和事件检查状态。

[2026122506_push_receipts.sql](../crates/vane-db/migrations/2026122506_push_receipts.sql) 在 push_receipts 按密钥 ID 和幂等标识摘要唯一占位，仅保存内容摘要和脱敏结果。提交前占位，网络请求不持有事务，未结算记录不能自动重发。随数据库备份保留。
