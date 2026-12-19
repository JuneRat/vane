# 数据库与数据模型

PostgreSQL 18，使用当前基线与后续嵌入迁移。

## 部署与数据库身份

两种 [NAS 模板](deployment.md#单文件-compose) 共用 PostgreSQL 18、嵌入迁移及受限权限集合。NAS 入口 `nas-start` 在启动业务前调用独立的 `vane migrate` 子进程，先检查数据库版本和能力。维护进程成功退出后才以 UID 10001 启动应用。默认项目使用独立 PG 服务，通过 `VANE_PG_RUNTIME_PASSWORD` 创建或配置本项目的 vane_runtime。常驻进程只持有运行口令。默认库的维护口令来自只读卷，已有库通过 Compose secret 提供。启动时检查运行用户不能读取维护口令文件，口令只在迁移子进程中使用。容器内 root 和 Docker 管理员仍可访问该挂载，需限制管理权限。直接运行核验与恢复命令不触发自动迁移。

已有 PG 使用库所有者执行迁移，并通过 `VANE_PG_EXISTING_ROLE` 指定预先创建的受限登录角色。该参数与自动配置口令互斥。首次要求 public 无表等关系对象，后续要求存在迁移历史和恢复准入表。只允许专用库，运行账号与库所有者分离，不得拥有对象、角色成员身份、建表能力或管理权限。授予 public 业务表读写、序列和函数权限，撤回迁移历史表的写权限。外部路径不创建角色或修改密码。外部 PG 的备份由 [pgtools 客户端](deployment.md#停服备份) 完成。

应用查询池每次新建连接先取得共享维护锁，PG 重启后重连同样执行。离线准备恢复使用独占锁。应用运行时不要执行恢复，维护开始前仍须停掉所有 core/all 进程。

## 主密钥绑定

[迁移 2026121901](../crates/vane-db/migrations/2026121901_root_identity.sql) 为 `sync_tasks` 增加 `local_root_dev`、`local_root_ino`，以规范十进制字符串保存无符号 64 位值。两列同时为空表示尚未确认。登记时在事务外核对目录，在全局根锁内复核完整登记快照。已退役目录继续占用原身份。恢复准入在核对快照后与审计同事务写入确认的身份。

[迁移 2026121503](../crates/vane-db/migrations/2026121503_master_key_check.sql) 增加单行表 `master_key_check`。core/all 首次启动生成随机标识，用主密钥和专用行 AAD 封装固定校验值。并发插入冲突后读取并验证胜出的记录。运行角色不能更新或删除该行。后续启动先核验再恢复业务。只读恢复不补写记录，缺失、损坏或密钥不符均失败。详见[成套备份](deployment.md#备份前提)。

## 整理通知

[迁移 2026121502](../crates/vane-db/migrations/2026121502_organizer_alerts.sql) 通过 `organizer_alert_conditions` 汇总仍需处理的执行。`organizer_alerts` 按执行 ID 保存最近一轮领取、投递结果与累计轮次，受执行外键约束。并发领取使用条件更新，回执须匹配领取期限。行为见[整理异常通知](features.md#通知)。

## 多目标映射

[2026121501_output_targets.sql](../crates/vane-db/migrations/2026121501_output_targets.sql) 将账号与远端根的唯一性限定到主任务。独立输出通过 `sync_tasks.source_task_id` 和账号、远端 ID、路径的复合外键绑定来源。每个目标与 `sync_runs.source_run_id` 的组合至多登记一次。来源历史可独立清理。`output_play_keys` 按任务、文件和网盘键保存随机引用，解析还需匹配当前受管文件。运行规则见[多目标输出](features.md#受管文件与多目标输出)。

## 当前持久模型

| 业务 | 主要持久内容 |
| --- | --- |
| cloud | accounts、账号 115 身份、配额/冷却、授权会话与凭据恢复审计 |
| library | sync_tasks 当前绑定与策略、library_requests、cron/事件/重试身份、sync_runs 与分页暂存、cloud_dirs、media_files、观察/覆盖/缺失、子树核验与本地意向处置 |
| organizer | 规则、预演、当前执行日志与逐修订审计、控制/处置、目录占用、完成事实与可靠入库交接 |
| media | 媒体实例、任务绑定、持久刷新意向、预热策略/进度与逐视频发现目标 |
| 管理与播放 | 节点授权/实例范围、配置修订、运行历史、告警和有界观测 |

迁移 2026121401 增加 `organizer_checks`，每条规则保存规则更新时间、下次检查时间与可选稳定摘要。Web 写入许可存入 `application_settings.organizer_write`，见[定时检查与自动归档](features.md#执行与核验)。

持久行经所属域受检构造还原，非法枚举、ID、状态、版本或配额不能变成默认实体。账号状态归 cloud，入库运行和审批状态归 library，SQL 约束与领域 wire 值由测试核对。

media_files 保存当前受管身份、远端与本地路径、强指纹、状态、row_version 和最近确认。旧 missing_scans 与 last_missing_run_seq 已删除，缺失进度只在 library_missing 中保存并引用 library_cleanup_observations 的有效观察。管理 API 与控制台不再展示旧连续缺失扫描字段。

基线中的 `sync_tasks.cron_expr` 保留为闲置列，任务仓储不读写它，已有值不参与调度。有效任务计划仅使用 [incremental_cron_expr](features.md#入库请求)。

## 事务与恢复不变量

- 一请求一逻辑运行，同 UUID、固定目标和配置代次，不同请求不得借用暂停运行。
- 运行分页将文件暂存、该页的 cloud_dirs 目录观察和检查点放入同一短事务，归属和序号取自运行行。并发遍历提交后才公布内存游标，失败或中断可从上一页重试。固定目录观察的分页同样原子提交。物化和外部 HTTP 在事务外进行。
- 当前子树检查点保存版本 1、固定路径和目录 ID，旧无身份或无版本检查点不再读取。
- 整理完成事实与持久入库请求同事务，入库结算与媒体刷新意向同事务。效果成功和下游结果分别表达。
- 凭据 CAS、unknown effects、不可变审计、受管文件强指纹与当前节点授权持续受保护。
- 恢复开放会清空派生缺失进度并保留观察审计，不允许旧观察直接越过新的宽限。

## 迁移与版本边界

唯一初始迁移为 [2026121201_current.sql](../crates/vane-db/migrations/2026121201_current.sql)。它直接建立当前 schema、索引/约束/触发器与路由修订单例，不执行历史数据回填。原 0001–0040 链已移除，其原批次验证不能作为当前迁移验收。

2026-12-12 用户明确允许旧 Vane 开发数据不保留。新安装/开发切换使用新空库，旧 schema 自动升级不受支持，迁移器和只读 verify-restore 必须核对嵌入迁移的版本、成功标记和 checksum。不能修改历史期限或状态制造通过，也不能把不完整当前表解释为空库存。

常驻进程使用受限运行身份，维护身份一次性初始化并授予业务表权限。旧开发实例的具体切换与配置范围见[交付方案](history/prototype-delivery-2026-12-12.md#当前开发基线切换2026-12-12)。该授权不包含网盘源文件、NAS Emby 或非受管文件。

## 备份与恢复

当前 [format 3 成套备份](deployment.md#备份前提)要求完整、静止、独立的 /data 快照及显式 key mode。数据库 dump、全部当前库存、凭据审计引用和文件清单必须匹配，旧 schema、format 1/2 和 key-only bundle 明确拒绝。

只读恢复入口先核对精确 schema，再读取当前账号、策略、节点授权、入库/整理/预热与凭据证据，不执行迁移、重放或派发。实际恢复使用新 restore-id，按[恢复准入](deployment.md#恢复顺序)核验当前绑定、凭据和未知副作用后单独开放。源码和镜像验证见[本轮迁移记录](validation/current-architecture-migration-2026-12-12.md)。

部分源码注释中的 `database.md §` 编号对应[重设计前的数据库章节](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md)，仅供历史追溯。
