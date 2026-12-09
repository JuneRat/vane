# Vane 数据库详细基线（重设计前，PostgreSQL 18）

> 本页从原数据库主文档迁入，保留重设计前字段、索引、状态转移、锁及恢复细节。迁移范围为 0001–0022，早期“核心 10 表”仅表示当时分组。概览见[数据库](../database.md)，新模型见[重设计方案](../prototype-architecture-redesign.md)；旧表不可变与向后兼容要求不约束新原型基线。

---

## 1. PostgreSQL 18 与 SQLx 通用约束

- **主键与时间**：所有主键默认 `UUID PRIMARY KEY DEFAULT uuidv7()`；所有时间列统一 `TIMESTAMPTZ`，Rust 侧映射 `time::OffsetDateTime`（注意：**UUIDv7 仅作为主键与索引局部性优化，不作为严格业务因果序列号**；同步版本比较一律使用任务内单调递增的 `run_seq` 与行级 `row_version`）。
- **状态与类型列**：早期核心表使用 `VARCHAR(32)`，未用数据库 ENUM/CHECK 固定状态集合；0019–0022 整理子系统另有明确的领域 CHECK，见本文相应章节。不能把早期取舍解释为全库禁止 CHECK。
  - **运行时代码与动态查询参数**：所有状态/类型字符串必须来自 `vane-core` Rust 枚举（`as_str()` / `FromStr`），严禁散落硬编码字面量。
  - **版本化 SQL 与部分索引谓词**：迁移脚本（如 `WHERE status = 'ACTIVE'`）及必须命中部分索引的固定查询**允许并应当保留受控字面量**（避免改用绑定参数导致 PG 通用预备计划无法证明满足部分索引谓词而退化）；须通过自动化测试校验这些固定 SQL 字面量与 `vane-core` 枚举定义完全一致。
- **批量入库**：统一采用 `UNNEST(...)` 驱动的单条 `INSERT ... ON CONFLICT DO UPDATE`，避免逐行往返。
- **SQLx 查询模式**：默认使用运行时 `sqlx::query` / `sqlx::query_as`（`FromRow`）；若后续启用编译期校验宏，必须同步提交 `.sqlx/` 目录并支持 `SQLX_OFFLINE=true`。
- **端口与映射**：`vane-db` 实现 `vane-core` 中定义的 `CredentialStore` 与仓储端口；Row 到领域实体统一经 `TryFrom<Row>` 调用受检构造函数或 `rehydrate(Params)`，禁止绕过领域不变量。
- **集成测试执行**：依赖真实 PG 18 的集成测试标记 `#[ignore]`，由 CI 独立拉起 `postgres:18-alpine` 执行 `cargo test --workspace -- --ignored`。测试统一从 `VANE_TEST_DATABASE_URL` 读取连接串（CI 由 service 容器注入；既有 PG 用例在本地未设置时跳过）。每个用例使用 UUID 后缀的独立命名，可在同一数据库上重复执行。事件工作器会遍历所有启用账号，相关服务端测试使用独立临时数据库，避免不同主密钥与 HTTP Mock 相互干扰；测试成功或 panic 后均删除临时库。[浏览器真实后端贯通用例](../browser-e2e.md) 要求 CREATEDB，并仅迁移新建测试库；显式执行缺少 PG/Node/Chromium 时失败，避免把未执行算作通过。默认 Workspace 测试仍无需外部服务。
- **版本化迁移**：`crates/vane-db/migrations/` 由 `sqlx::migrate!()` 内嵌，`0001_init.sql` 为 Phase 1 基线，`0002_phase2.sql` 为 Phase 2 增量，`0003_alert_cooldowns.sql` 增加告警冷却时间，`0004_task_prewarm.sql` 增加预热配置表，`0005_resolver_isolation.sql` 增加实例隔离字段与索引。封板后追加 `0006_panel_controls.sql`（停止运行、单次预热及预热到期索引重建）、`0007_run_progress.sql`（运行进度）、`0008_managed_files.sql`（文件目录索引）、`0009_event_sync.sql`（独立事件凭据、提示队列及扫描范围）、`0010_event_batches.sql`（批次受理版本、聚合期限和索引）、`0011_task_sync_options.sql`（任务同步策略）、`0012_targeted_prewarm.sql`（定向预热）、`0013_run_retention.sql`（历史保留与事件累计计数）和 `0014_event_observability.sql`（事件告警期限、观察窗口检测与待核对索引）。迁移文件**只能追加**，已执行文件不得改写；既有表和列禁止删除、重命名或改类型。新增列须可空或带兼容默认值，新子系统可追加表和索引；`0006` 只重建派生的预热到期索引，不删除业务数据。`tests/literals.rs` 对**每个**迁移文件校验受控字面量，`phase1_rows_survive_the_phase2_migration_in_place` 在一次性数据库里只应用 `0001` → 写入 Phase 1 真实形态的行 → 用完整迁移器补齐后续版本 → 用新 Row/仓储读回，证明原地升级无损可读。

后续迁移索引：`0015_application_settings.sql` 增加全局应用设置表；`0016_account_115_identities.sql` 增加账号的 115 真实身份与授权会话绑定；`0017_route_config_revision.sql` 增加持久化路由修订及任务根、媒体服务器和绑定变更触发器；`0018_operator_policies.sql` 将日常策略接入同一修订；0019–0022 增加整理规则/预演、执行日志、控制审计与完成交接。现有迁移序列为 `0001–0022`，分别参见本文后续章节及 [路由恢复](../operations-p2.md#core-独立恢复后的-proxy-收敛)、[日常策略](../admin-policies.md)。该索引描述已有结构，不代替对应候选的升级与恢复验收。

---

## 2. 核心 10 表与预热扩展表契约

2026-12-04 P1 追加迁移 `0011_task_sync_options.sql`（任务 JSON 同步策略）与 `0012_targeted_prewarm.sql`（独立 `auto_new` 默认关闭、共用探测期限 `auto_next_at`、`prewarm_targets` 意向队列）。新队列以文件/媒体服务器为联合键，任务/文件/服务器删除级联清理，含刷新回执、发现偏移、重试数和到期时间。配置换代清旧意向；HTTP 请求与回执写回分开，不持数据库事务。具体行为见 [P1 预热](../operations-p1.md#新入库自动预热)。

2026-12-04 P2 追加 `0013_run_retention.sql`：`task_event_totals(task_id UUID PRIMARY KEY REFERENCES sync_tasks ON DELETE CASCADE, batches NUMERIC, directory_requests NUMERIC, merged_reconciliations NUMERIC)` 三项非负且默认 0。从既有 EVENT 历史回填一次，触发器在审计更新的同一事务累加正增量。`sync_runs_retention_idx(finished_at,id)` 为有结束时间记录的派生索引。按天/每任务条数的有界清理保护运行、续扫、审批和仍被事件核对引用的审计；计数独立于历史，整库备份包含此表。配置、口径与内存播放统计边界见 [P2 运维](../operations-p2.md)。

> 除显式声明自然/联合主键的表（`account_quota_states`、`task_media_servers`、`sync_run_items`、`task_prewarm`、`account_event_sources`、`prewarm_targets`、`task_event_totals`）外，其余各表均含 `id UUID PRIMARY KEY DEFAULT uuidv7()`、`created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()`、`updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()`（纯审计表 `sync_runs`、`pending_deletes` 按需省略 `updated_at`）。
>
> 标注 `[0002 迁移新增]` 的列由 `0002_phase2.sql` 追加（Phase 1 的 `0001_init.sql` 不提前创建）；阶段标注保留各列与行为的引入时间；Phase 2 与 0.3.0 已实现的行为按相应验收记录核对，明确标为后续的驱动/分布式扩展仍未实现。

### 2.1 `accounts`（网盘账号）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `name` | `VARCHAR(128)` | `NOT NULL UNIQUE`，人类可读账号名 |
| `driver_kind` | `VARCHAR(32)` | `NOT NULL`，如 `115` |
| `status` | `VARCHAR(32)` | `NOT NULL`，`ACTIVE` / `REAUTH_REQUIRED` / `DISABLED` |
| `credentials_enc` | `BYTEA` | `NOT NULL`，带 `[version][kdf_mode]` 头的 XChaCha20-Poly1305 密文信封（AAD 绑定 `accounts.id`）；账号行仅在 OAuth `poll` 成功后创建 |
| `token_version` | `BIGINT` | `NOT NULL DEFAULT 1`，Refresh Token 乐观锁版本号 |
| `refresh_token_expires_at` | `TIMESTAMPTZ` | `NOT NULL`，`refresh_token` 绝对到期时间（115 官方：自首次授权起固定 1 年，刷新**不延长**；Wave 0 实测确认）。调度器在到期前 30 天告警，到期后账号置 `REAUTH_REQUIRED` |
| `expiry_alert_after` / `reauth_alert_after` | `TIMESTAMPTZ` | 可空，分别代表账号临期与重授权告警的下一次允许领取时间。重新授权时清空两列。状态切换时清空重授权告警期限 |
| `ip_scope` | `VARCHAR(32)` | `NOT NULL DEFAULT 'GLOBAL'`，`GLOBAL` / `IP_FAMILY` / `CLIENT_IP` |
| `quota_config` | `JSONB` | `NOT NULL DEFAULT '{}'::jsonb`，扁平 snake_case，每个键缺省回落安全默认（领域类型 `vane_core::entity::RateLimits`，经 `QuotaParams::validate` 校验；JSONB 编解码 `vane_db::json::QuotaConfigJson`），键全表见下 |

**`quota_config` 键契约（P2-1.1，向后兼容 Phase 1 既有行）**——Phase 1 只写前两个键，`{}` 与 `{"list_qps": …, "downurl_qps": …}` 等历史形态反序列化时新键全部回落默认，**无需数据迁移**；反向（旧代码读新行）忽略未知键。

| 键 | 类型 | 默认 | 取值约束 | 用途 |
| --- | --- | --- | --- | --- |
| `list_qps` | `f32` | `1.0` | 有限且 ∈ (0, 100] | 扫库列举 GCRA 桶（Phase 1） |
| `downurl_qps` | `f32` | `2.0` | 有限且 ∈ (0, 100] | 取链 GCRA 桶（Phase 1） |
| `qpm` | `u32` | `120` | ≥ 1 | 账号级取链每分钟环形窗（P0/P1/P2 共享，`[Phase 2]`） |
| `qph` | `u32` | `1200` | ≥ 1 | 账号级取链每小时环形窗（`[Phase 2]`） |
| `p0_reserve_ratio` | `f32` | `0.35` | ∈ [0.35, 0.9]：P0 硬性预留下限，且必须给 P1 留池 | P0 播放通道在 QPM/QPH 中的预留份额（architecture.md §5.3） |
| `p2_max_hour_utilization` | `f32` | `0.50` | ∈ (0, 1] | 小时利用率高于此值即饿死 P2 全量扫描/后台探测 |
| `sync_cooldown_secs` | `u64` | `1800` | ∈ [1, 86400] | `SyncBreaker` 冷却时长（建议 30–60 分钟） |
| `playback_cooldown_secs` | `u64` | `60` | ∈ [1, 86400] | `PlaybackBreaker` 冷却时长（与 sync 冷却双域物理隔离） |

- **跨字段约束（有意不在存储层强绑，交给 `[Phase 2]` 三通道限流器在求值时取较严者）**：允许单独调小 `qph` 而不动 `qpm`（也允许 `qpm > qph`），分钟窗与小时窗各自独立判定、命中任一即拒绝；P2 的小时放行上限按 `min(p2_max_hour_utilization, 1 − p0_reserve_ratio)` 求值，**绝不侵入 P0 硬预留池**。JSONB 以 `f32` 最短十进制形式落库（`0.35` 即存 `0.35`，而非拓宽为 `f64` 后的 `0.3499999940395355`），反序列化回 `f32` 精确还原。

管理 PATCH 在短事务中通过 `SELECT FOR UPDATE` 读取当前账号，合并限流、名称、IP 作用域与状态后一次 UPDATE，唯一约束或验证失败整体回滚；提交成功后更新进程限流器。管理接口仅允许请求 ACTIVE/DISABLED；当前 REAUTH_REQUIRED 拒绝两种状态写入，DISABLED 且 Refresh Token 已过期时拒绝启用，均需重新扫码。OAuth 重授权事务仍是恢复有效凭据的入口；不在账号事务内调用外部 HTTP。

### 2.2 `account_quota_states`（高频冷却与配额状态，1:1 隔离 MVCC 膨胀）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `account_id` | `UUID` | `PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE` |
| `sync_cooldown_until` | `TIMESTAMPTZ` | 可空，同步通道冷却截止时间（Phase 1 起用） |
| `refresh_cooldown_until` | `TIMESTAMPTZ` | 可空，`40140117` 刷新通道冷却截止时间（Phase 1 起用） |
| `playback_cooldown_until` | `TIMESTAMPTZ` | `[0002 迁移新增]` 可空，`PlaybackBreaker` 冷却截止时间（`[Phase 2]` 由播放通道 `429` 写入） |
| `window_snapshot` | `JSONB` | `[0002 迁移新增]` `NOT NULL DEFAULT '{}'::jsonb`，三通道 governor 的状态快照（P2-1.2）：`{"version":1,"limits":{…quota_config…},"windows":{"minute":n,"hour":n},"last_p0_at_secs":f\|null,"breakers":{"sync":{…},"playback":{…}}}`，每个 breaker 为 `{state: closed\|open\|half_open, open_for_secs, factor, effective_factor, recovery_secs}`；由 `vane-server` 每 2 s 及状态跳变后经 `SnapshotSink` 整体替换写入，重启后仅 `factor` 被恢复——开/闭状态以两列冷却为准 |

- 三列冷却时间**按通道独立写入**（`accounts::set_sync_cooldown` / `set_refresh_cooldown` / `set_playback_cooldown`，均为单列 UPSERT）：同步通道遇 `429` 写 `sync_cooldown_until` 时绝不能覆盖 `40140117` 写下的 `refresh_cooldown_until`，反之亦然；播放冷却同样只写自己的一列（`cooldowns_are_written_per_channel`）。播放触发 429 若需联动暂停扫库，由调用方**显式**再调 `set_sync_cooldown`，而不是靠一次写入顺带。
- `accounts::update_window_snapshot(pool, id, &value)` **整体替换**快照（调用方持有完整快照；显式 `{}` 即清零），同样不触碰任何冷却列；配额状态行不存在时走 INSERT 分支顺带建行。
- **冷却列是熔断的权威截止**（§5.3）：`sync_cooldown_until` / `playback_cooldown_until` 由触发熔断的一方按 governor 算出的同一截止写入；同步运行启动时内存熔断向它们对齐——可以比内存更短（管理员清除即转 Half-Open 探测），也可以更长。调度器只读这两列决定是否派发/续扫非 FULL 运行；FULL 需手动指定原目录。

### 2.3 `media_servers`（多 Emby / Jellyfin 实例）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `name` | `VARCHAR(128)` | `NOT NULL UNIQUE` |
| `server_kind` | `VARCHAR(32)` | `NOT NULL`，`EMBY` / `JELLYFIN` |
| `upstream_url` | `TEXT` | `NOT NULL`，上游媒体服务器根地址 |
| `api_key_enc` | `BYTEA` | `NOT NULL`，带 `[version][kdf_mode]` 头的加密管理员 API Key（仅后台刷库使用，AAD 绑定 `media_servers.id`） |
| `route_host` | `VARCHAR(255)` | 可空，部分唯一索引 `WHERE route_host IS NOT NULL`（小写规范化） |
| `resolver_host` | `VARCHAR(255)` | `[0005]` 可空，无端口的小写内部 Host，部分唯一索引 `WHERE resolver_host IS NOT NULL` |
| `resolver_allow_cidrs` | `JSONB` | `[0005]` `NOT NULL DEFAULT '[]'::jsonb`，合法 IPv4/IPv6 CIDR 字符串数组，网络地址规范化；IPv4-mapped IPv6 前缀 ≥96 转 IPv4 |
| `listen_port` | `INTEGER` | 可空，独立端口监听（需与 `route_host` 至少配置其一；无 `route_host` 时建部分唯一索引 `UNIQUE (listen_port) WHERE route_host IS NULL AND listen_port IS NOT NULL`） |
| `path_prefix_map` | `JSONB` | `NOT NULL DEFAULT '[]'::jsonb`，宿主机/容器挂载路径前缀映射（`:8097` 优先用于由 `Item.Path` 反推唯一 `task_id`） |
| `enabled` | `BOOLEAN` | `NOT NULL DEFAULT TRUE` |

### 2.4 `sync_tasks`（同步任务）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `name` | `VARCHAR(128)` | `NOT NULL UNIQUE` |
| `account_id` | `UUID` | `NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT` |
| `remote_root_id` | `VARCHAR(64)` | `NOT NULL`，网盘根目录 ID（19 位按字符串存） |
| `remote_root_path` | `TEXT` | `NOT NULL`，规范化远端根路径 |
| `local_root` | `TEXT` | `NOT NULL UNIQUE`，规范化本地绝对根目录（应用层全局校验禁父子嵌套重叠） |
| `last_run_seq` | `BIGINT` | `NOT NULL DEFAULT 0`，任务内严格单调递增同步序号计数器 |
| `delete_budget_config` | `JSONB` | `NOT NULL DEFAULT '{}'::jsonb`，视频与元数据各自删除预算阈值 |
| `pending_alert_after` | `TIMESTAMPTZ` | 可空，按任务汇总发送待审批删除告警的下一次允许领取时间 |
| `soft_delete_scans` | `INTEGER` | `NOT NULL DEFAULT 2`，软删除宽限扫描次数（≥ 1） |
| `max_component_bytes` | `INTEGER` | `NOT NULL DEFAULT 240`，单段文件名最大 UTF-8 字节数 |
| `fsync_files` | `BOOLEAN` | `NOT NULL DEFAULT FALSE`，是否对落盘文件逐个 `sync_all()` |
| `sync_options` | `JSONB` | `[0011] NOT NULL DEFAULT '{}'::jsonb`，`exclude_dirs/exclude_files` 名称规则、`min_video_bytes` 最小视频字节数与 `download_nfo/download_subtitles/download_images`；旧行按兼容默认值经 `SyncOptions::new` 还原，规则及阈值约束见 [同步分类](architecture-baseline.md#63-分类落盘与-strm-命名规则) |
| `cron_expr` | `VARCHAR(64)` | 兼容旧数据；调度器忽略。API 拒绝非空写入，完整扫描仅手动指定目录 |
| `incremental_cron_expr` | `VARCHAR(64)` | `[0002 迁移新增]` 可空；增量同步（P2-1.3）的调度表达式，保留 Cron **归一化与校验**（5 段前补秒位、6/7 段原样、非法 `400`；`PATCH` 省略保持、`null` 清空），经 `SyncTaskParams` 同一长度规则（≤ 64）入库 |
| `incremental_watermark` | `TIMESTAMPTZ` | 单调时间游标。NULL 时仅从本轮开始减安全窗口读取近期文件，不退化全量。仅无列表/下载/文件系统错误的 INCREMENTAL 推进到本轮开始与最大暂存 mtime 较大者；推进资格来自物化阶段结果而非观测计数；FULL/其他模式不推进，PATCH 不修改 |
| `enabled` | `BOOLEAN` | `NOT NULL DEFAULT TRUE` |

- **约束与不可变性**：
  - 同 `account_id` 下建 `UNIQUE (account_id, remote_root_id)`；创建任务或修改无记录任务的归属根时，在 `SyncRoots` 事务级 advisory lock 下于同一短事务读取、检查并写入，拒绝任意任务间本地根父子重叠，以及同账号内远端根父子重叠；
  - **Phase 1 归属字段不可变**：任务一旦产生任何 `media_files`、`sync_runs` 或 `pending_deletes` 记录，普通 `PATCH` **严禁修改 `account_id`、`remote_root_id`、`local_root`**（返回 `409 Conflict`），所有任务管理变更均须持有任务级 `PgAdvisoryLockGuard`。

### 2.5 `task_media_servers`（M:N 绑定表）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `task_id` | `UUID` | `NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE` |
| `media_server_id` | `UUID` | `NOT NULL REFERENCES media_servers(id) ON DELETE CASCADE` |
| `library_id` | `VARCHAR(128)` | 可空，可选按库精准刷库 ID |
| `created_at` | `TIMESTAMPTZ` | `NOT NULL DEFAULT NOW()` |

- 联合主键：`PRIMARY KEY (task_id, media_server_id)`。

### 2.6 `cloud_dirs`（远端目录快照）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `task_id` | `UUID` | `NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE` |
| `dir_id` | `VARCHAR(64)` | `NOT NULL`，网盘目录 ID |
| `parent_dir_id` | `VARCHAR(64)` | 可空 |
| `remote_rel_path` | `TEXT` | `NOT NULL` |
| `remote_mtime` | `TIMESTAMPTZ` | 可空 |
| `last_seen_run_seq` | `BIGINT` | `NOT NULL DEFAULT 0` |

- 唯一约束：`UNIQUE (task_id, dir_id)`。
- `by_rel_path` 用于审批与目录定位；`by_dir_id` 用于识别受影响对象。增量每个父目录首次使用都查实时祖先链后回填，不能把旧路径快照当当前事实。FULL 仅按显式目录的字面前缀清理旧快照，部分模式不清理。

同一路径可能同时保留旧目录和同名替换目录。按路径查询优先取最近观察到的记录，依次按 `last_seen_run_seq`、`updated_at`、`id` 降序取一条。

### 2.7 `media_files`（受管文件主表）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `task_id` | `UUID` | `NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE` |
| `account_id` | `UUID` | `NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT` |
| `driver_kind` | `VARCHAR(32)` | `NOT NULL` |
| `file_id` | `VARCHAR(64)` | `NOT NULL`，网盘文件 ID（全链路 `String`） |
| `play_key` | `VARCHAR(128)` | 可空（仅 `VIDEO` 必填，如 115 `pick_code`） |
| `file_category` | `VARCHAR(32)` | `NOT NULL`，`VIDEO` / `SUBTITLE` / `NFO` / `IMAGE` |
| `remote_rel_path` | `TEXT` | `NOT NULL` |
| `local_rel_path` | `TEXT` | 可空；**Vane 登记并预约的相对路径；当前对象的归属须按 §4.5 强指纹重验**（`CONFLICT_CREATE` 未曾落盘时为 `NULL`） |
| `pending_target_path` | `TEXT` | 可空；`MOVING` 写前意向或 `CONFLICT_MOVE` 阻塞时的目标相对路径 |
| `size_bytes` | `BIGINT` | `NOT NULL` |
| `sha1` | `VARCHAR(64)` | 可空，小写十六进制 |
| `remote_mtime` | `TIMESTAMPTZ` | 可空 |
| `status` | `VARCHAR(32)` | `NOT NULL`，`WRITING` / `ACTIVE` / `MOVING` / `DELETE_FROZEN` / `DELETED` / `CONFLICT_CREATE` / `CONFLICT_MOVE` |
| `row_version` | `BIGINT` | `NOT NULL DEFAULT 1`，每次状态或路径变更递增，用于审批精确版本校验；`touch_seen`（重现/刷新 seen 时重置 `missing_scans` 与 `delete_protected`）与 `advance_missing` 同样递增，确保冻结前的任何快照在文件重现后立即失效 |
| `missing_scans` | `INTEGER` | `NOT NULL DEFAULT 0`，连续零报错扫描未见次数 |
| `delete_protected` | `BOOLEAN` | `NOT NULL DEFAULT FALSE`，管理员驳回删除后置 `TRUE` 免重复冻结骚扰；文件远端重现时自动复位 `FALSE` |
| `last_seen_run_seq` | `BIGINT` | `NOT NULL DEFAULT 0`，最近一次在远端确认存在的任务单调 `run_seq` |
| `last_missing_run_seq` | `BIGINT` | `NOT NULL DEFAULT 0`，最近一次推进 `missing_scans` 的 `run_seq`（幂等防同一轮重试重复累加） |
| `last_seen_at` | `TIMESTAMPTZ` | `NOT NULL DEFAULT NOW()` |

- 唯一约束：
  - `UNIQUE (task_id, file_id)`
  - 持盘路径部分唯一索引（覆盖所有在磁盘上持有 `local_rel_path` 的状态，防止冲突或冻结期间被其他记录抢占同一路径）：
    ```sql
    CREATE UNIQUE INDEX uq_media_files_owned_local_path
        ON media_files (task_id, local_rel_path)
        WHERE local_rel_path IS NOT NULL
          AND status IN ('ACTIVE', 'WRITING', 'MOVING', 'DELETE_FROZEN', 'CONFLICT_MOVE');
    ```

封板后增加托管目录索引 `media_files_task_catalog_idx (task_id, id)`（迁移 0008），供按任务的文件目录游标查询使用。查询与修复接口见 [架构 §7.8](architecture-baseline.md#78-托管文件管理与定点修复封板后补充2026-12-03)。

### 2.8 `sync_runs`（同步运行审计）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `task_id` | `UUID` | `NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE` |
| `run_seq` | `BIGINT` | `NOT NULL`，由 `sync_tasks.last_run_seq` 原子递增分配，`UNIQUE (task_id, run_seq)` |
| `mode` | `VARCHAR(32)` | `NOT NULL`，`FULL`（有界 BFS 全量，Phase 1）/ `INCREMENTAL`（平铺倒序增量，P2-1.3）/ `PATH_TRIGGER`（Webhook 定点入库，P2-1.3）/ `FILE_REPAIR`（管理员显式选择的文件修复），字面量受 `tests/literals.rs` 与 `vane-core` 枚举一致性校验。`EVENT` 为受限事件目录核对；无水印增量仍记 INCREMENTAL，绝不转 FULL；只有 `FULL` 进入步骤 6–7（推进 `missing_scans` / 删除） |
| `status` | `VARCHAR(32)` | `NOT NULL`，`RUNNING` / `PAUSED_COOLDOWN` / `COMPLETED` / `ABORTED_ERROR` / `DELETE_FROZEN` / `CANCELLED`（服务启动时对无活跃锁的残留 `RUNNING` 自动对账：有 `bfs_checkpoint` 转 `PAUSED_COOLDOWN`，否则转 `ABORTED_ERROR` 并清理暂存表） |
| `cancel_requested` | `BOOLEAN` | `NOT NULL DEFAULT FALSE`，迁移 0006；仅运行停止接口置位，取消后保留用于审计 |
| `failed_dirs` | `INTEGER` | `NOT NULL DEFAULT 0`，按运行累计。BFS 跳过失败目录前持久化，冷却或重启续扫沿用该计数，非零时禁止差分与删除。定点运行放弃整个旧子树时，与旧暂存和断点在同一事务重置此计数 |
| `baseline_video_count` | `INTEGER` | `NOT NULL DEFAULT 0`，扫描开始时活跃视频基数 `N_video` |
| `baseline_meta_count` | `INTEGER` | `NOT NULL DEFAULT 0`，扫描开始时活跃元数据基数 `N_meta` |
| `bfs_checkpoint` | `JSONB` | 可空，断点游标（与 `sync_run_items` 同短事务提交，终态时清空），形状随 `mode`：`FULL` 与 `PATH_TRIGGER` 均为 `{queue, cursors}` 并携带 `target`（调用方请求的远端相对路径）与 `locating`（仍在逐级定位时为 `true`，此时 `queue` 为最后一个已解析目录）。请求子树第一页之前持久化含 `target_dir_id` 的初始扫描断点，用于续扫前核对实时路径。旧扫描断点缺此键时，原子清除该轮暂存并回到任务根重新定位；`INCREMENTAL` 为 `{"next_offset": N}`（平铺列表页偏移）；EVENT 为 `{requests: [{directory_id, recursive}, …]}`（1–64 项），兼容迁移 0010 之前的 `{directory_id, recursive}`；恢复时重新核对所有目录实时路径与覆盖关系。续扫沿用原 `sync_run_id`/`run_seq` 并按行内 `mode` 解码，增量或定点断点无法解码，以及定点运行缺少断点或有效 `target` 时，视为不可续（`ABORTED_ERROR`） |
| `stats` | `JSONB` | `NOT NULL DEFAULT '{}'::jsonb`，新增/移动/冲突/删除计数；每秒观测采样，暂停/终态额外保存，续扫沿用已保存累计值 |
| `progress` | `JSONB` | `NOT NULL DEFAULT '{}'::jsonb`，迁移 0007；最近阶段、采样时间、活动、文件处理计数及最多 100 项类型化失败/冲突，不参与恢复与删除决策 |
| `scope_path` | `TEXT` | 迁移 0009；手动 FULL 的相对目录，空串为明确选择任务根；其他模式及旧记录为 NULL，终态保留 |
| `error_summary` | `TEXT` | 可空 |
| `started_at` | `TIMESTAMPTZ` | `NOT NULL DEFAULT NOW()` |
| `finished_at` | `TIMESTAMPTZ` | 可空 |

管理接口手动触发 FULL / INCREMENTAL / PATH_TRIGGER 时，在返回 `202 + run_id` 前用 `start_with_checkpoint` 原子分配运行序号、创建 RUNNING 记录及初始断点。FULL/PATH_TRIGGER 保存定位阶段与目标，INCREMENTAL 保存 next_offset=0；响应后即使后台尚未执行就中断，启动对账仍可归档为 PAUSED_COOLDOWN 并恢复原 run_id。FULL 继续要求管理员明确同目录恢复，不能自动扩大扫描范围。

运行历史查询支持可选任务、状态与模式过滤，按 `(started_at DESC, id DESC)` 稳定排序。`before` 游标引用已有运行的同一二元组并排他查询，避免新增运行导致偏移分页重复或遗漏；游标记录已删除时返回空页。查询参数及管理台行为见 [architecture.md §7.5](architecture-baseline.md#75-管理-web-ui-与运维接口)。迁移 `0006_panel_controls.sql` 新增 `cancel_requested BOOLEAN NOT NULL DEFAULT FALSE`：按运行 ID 持久化停止意图，与运行终态/水印事务串行化；停止已被受理则归档为 `CANCELLED`，清空暂存与断点，不推进水印。启动对账在任务锁空闲时优先结束带标记的 RUNNING/PAUSED_COOLDOWN，不能将其恢复为可续扫状态。停止只影响该次运行，任务开关和以后 Cron 不变。

`progress` 结构见 [架构 §7.7](architecture-baseline.md#77-部署自检与运行详情封板后补充2026-12-03)。旧记录默认为 `{}`，API 映射为 null。观测写入只合并 `stats` 并替换 `progress`，不能修改状态、停止标记、断点或水印。采样写入者始终处于任务锁持有期内，运行退出即停止；失败采样不影响同步。崩溃可能损失最后一秒附近的观测，恢复仍读取 `bfs_checkpoint` 与 `sync_run_items` 的原子事实。终态可能比最后一次采样先可见，客户端须以运行状态为准。

`FILE_REPAIR` 的 `bfs_checkpoint` 保存 `{action, files: [{id, row_version}]}`（存储内部版本为整数，API 输入输出版本为字符串）。受理前持任务锁核对全部选择，受理后已存在运行行与断点；无需新增修复队列表。恢复必须重新清空暂存并核验精确选择，断点缺失/无效即中止，不回退全量。模式不推进水印、缺失或删除；两项 baseline 记 0。原有取消与恢复互斥规则同样适用。

### 2.9 `pending_deletes`（删除预算冻结审批清单）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `task_id` | `UUID` | `NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE` |
| `sync_run_id` | `UUID` | `NOT NULL REFERENCES sync_runs(id) ON DELETE RESTRICT`；`expected_row_version` 为该行转 `DELETE_FROZEN` **之后**的 `row_version` |
| `sync_run_seq` | `BIGINT` | `NOT NULL`，触发冻结的严格单调 `run_seq` |
| `media_file_id` | `UUID` | `NOT NULL REFERENCES media_files(id) ON DELETE CASCADE` |
| `expected_row_version` | `BIGINT` | `NOT NULL`，冻结瞬间 `media_files.row_version` 快照 |
| `file_id` | `VARCHAR(64)` | `NOT NULL`，冻结快照的网盘 `file_id` |
| `file_category` | `VARCHAR(32)` | `NOT NULL` |
| `local_root_snapshot` | `TEXT` | `NOT NULL`，冻结瞬间 `sync_tasks.local_root` 快照 |
| `local_rel_path` | `TEXT` | `NOT NULL`，冻结快照的本地相对路径 |
| `resolution` | `VARCHAR(32)` | `NOT NULL`，`PENDING` / `APPROVED_EXECUTED` / `REJECTED_DISCARDED` / `AUTO_CANCELLED_REAPPEARED` / `SKIPPED_STALE` |
| `resolved_at` | `TIMESTAMPTZ` | 可空 |

- 部分唯一索引：`CREATE UNIQUE INDEX uq_pending_deletes_active_file ON pending_deletes (media_file_id) WHERE resolution = 'PENDING';`（同一文件不重复入待审队列）。
- `sync_run_id` 的 `RESTRICT` 只阻止**直接删除 `sync_runs` 行**（审计历史不可被单独抹掉）；删除 `sync_tasks` 时，同一语句内 `sync_tasks → pending_deletes` 与 `sync_tasks → sync_runs` 两条级联一并执行，PostgreSQL 在顶层语句结束才校验 `RESTRICT`，此时引用行已被删除——因此 `sync_tasks::delete` 连同未审批（`PENDING`）的删除提案一起级联清理（PG 18 实测，`task_delete_cascades_pending_deletes_still_referencing_runs`）。

### 2.10 `sync_run_items`（页级原子 BFS 断点暂存表）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `sync_run_id` | `UUID` | `NOT NULL REFERENCES sync_runs(id) ON DELETE CASCADE` |
| `file_id` | `VARCHAR(64)` | `NOT NULL`，网盘文件 ID |
| `play_key` | `VARCHAR(128)` | 可空 |
| `file_category` | `VARCHAR(32)` | `NOT NULL` |
| `remote_rel_path` | `TEXT` | `NOT NULL` |
| `size_bytes` | `BIGINT` | `NOT NULL` |
| `sha1` | `VARCHAR(64)` | 可空 |
| `remote_mtime` | `TIMESTAMPTZ` | 可空 |

- 联合主键：`PRIMARY KEY (sync_run_id, file_id)`。
- **单任务单可续扫运行**：运行进入前与启动对账时执行 `sync_runs::supersede_extra_paused`——同一任务除最新一条外的 `PAUSED_COOLDOWN` 运行置 `ABORTED_ERROR`（`error_summary = superseded…`）并删除其暂存行；`purge_orphan_staging` 在启动时删除所有终态运行残留的暂存行。三种模式的运行共用这张表：`INCREMENTAL` 每页、`PATH_TRIGGER` 定位的每一步与 BFS 的每页都以 `commit_page` 原子提交暂存行 + 断点；`max_staged_mtime(run_id)` 供增量运行在清空暂存前读取水印候选。
- **页级原子契约**：BFS 每拉取完一页目录结果，**必须在同一短事务内** `UNNEST` 批量 `INSERT ... ON CONFLICT (sync_run_id, file_id) DO UPDATE` 写入本表并更新 `sync_runs.bfs_checkpoint`。BFS 调用方必须串行协调所有 worker 的检查点提交，仅在成功后发布内存进度；过滤空页也不得越过其他未提交页面。提交失败或中断时以最后成功的页事务恢复；运行进入终态（`COMPLETED` / `ABORTED_ERROR` / `DELETE_FROZEN` / `CANCELLED`）后立即删除该 `sync_run_id` 对应暂存行。

---

### 2.11 `task_prewarm`（Phase 3 迁移 0004，面板控制扩展迁移 0006）

| 列名 | 类型 | 约束与说明 |
| --- | --- | --- |
| `task_id` | `UUID` | 主键，外键 `sync_tasks(id) ON DELETE CASCADE`；无配置行等价于默认关闭 |
| `enabled` | `BOOLEAN` | 默认 `false`，定时开关，独立于任务总开关 |
| `manual_requested` | `BOOLEAN` | `NOT NULL DEFAULT FALSE`，持久化单次预热请求；终态或保存配置时清除，不改变 enabled |
| `cron_expr` | `VARCHAR(64)` | 非空，默认 UTC `0 0 18 * * *`，Admin 入口归一化及校验未来时间 |
| `interval_secs` | `INTEGER` | 默认 60，CHECK 10–3600 |
| `max_items` | `INTEGER` | 默认 100，CHECK 1–1000 |
| `generation` | `UUID` | 默认 `uuidv7()`；配置保存或接受单次预热时更换，用于拒绝旧轮次写回，不作为业务排序 |
| `next_run_at` | `TIMESTAMPTZ` | 下一步骤或下一轮到期时间，定时关闭且无单次请求时为 NULL；部分索引 `(next_run_at, task_id) WHERE enabled OR manual_requested` |
| `state` | `JSONB` | 默认 `{}`；实例 ID/分页偏移、本轮状态/计数、重试数、起止时间及脱敏原因 |
| `updated_at` | `TIMESTAMPTZ` | 每次配置或进度写入更新 |

策略还原经 `vane_core::prewarm::PrewarmPolicy` 验证。配置和进度均用独立短语句提交；进度写回必须匹配 `task_id + generation + (enabled OR manual_requested)`。单次请求通过独立标记入队，拒绝已有排队/进行中的批次，沿用服务端/偏移游标；终态原子清标记，定时关闭时清调度期限。配置保存清单次标记并换代。轮次不创建 `sync_runs`，不推进同步水印、缺失计数或删除状态。进度按媒体服务器实例及偏移保存，故障后重新查询完整性；不复制媒体服务器轨道数据。具体字段含义、错误退避与停止语义见 [预热契约](../mediainfo-prewarm.md)。整库备份包含本表；三种主密钥模式的恢复回归逐列比较配置、代次、调度期限和扫描状态。恢复实例接管时启用的任务会按保存期限继续，恢复演练本身仅执行只读校验入口。

### 2.12 `route_config_state`（运行态路由配置修订）

迁移 `[0017]` 建立单例行，`revision BIGINT NOT NULL` 从 1 开始。对 `sync_tasks` 的插入、删除及 `local_root` 更新，对 `media_servers` 的增删改，以及对 `task_media_servers` 的增删改，均在同一数据库事务内递增修订号；事务回滚不发布修订。它是 core 与 proxy 路由快照的版本来源，不是业务实体或可由管理 API 修改的配置。首次 proxy bootstrap 同样必须保存这份修订，后续 304 不改变已安装版本。core 以只读 `REPEATABLE READ` 事务同时读取修订号、任务根、实例和绑定，sidecar 随快照携带修订号；proxy 只接受不低于当前值的快照，防止较旧的并发读取晚到覆盖新路由。

## 3. `media_files` 索引与热路径解析

### 3.1 索引设计

除上述两个唯一索引外，建立以下查询与对账索引：
- `(task_id, status)`：按任务筛选活跃/意向/冻结/冲突记录与统计基数 `N`；
- `(task_id, play_key) WHERE play_key IS NOT NULL`：按 `play_key` 移动匹配；
- `(task_id, sha1, size_bytes) WHERE sha1 IS NOT NULL`：按内容指纹移动匹配；
- 播放热路径**非唯一部分覆盖索引**：
  ```sql
  CREATE INDEX idx_media_resolve_active
      ON media_files (driver_kind, play_key)
      INCLUDE (id, account_id, task_id, file_category, size_bytes)
      WHERE status = 'ACTIVE';
  ```

### 3.2 热路径查询与跨账号碰撞 Fail-Closed 规则

实例作用域的生产取链使用 `RESOLVE_AUTHORIZED_SQL`：在同一 SQL 语句中把请求的任务集与 `task_media_servers`、`media_servers.enabled` 交集，再选择 ACTIVE 文件。实例身份来自可信 proxy 路由，通过独立 Sidecar Bearer 传到 core；旧快照的任务集仅能收窄授权。缺失实例、实例停用/删除、无绑定或空交集均拒绝。每次取链先查库，命中 CDN 缓存仍不豁免；取链/等待 singleflight 完成后再次查询，并确认命中账号仍是生成链接的账号。在最后一次查询开始前已提交的解绑/停用立即生效，不等待快照或缓存 TTL；最后查询之后与响应发出间的并发提交，以及此前已发出的 CDN URL，不提供跨系统原子撤销保证。任何查询失败均不返回链接，不在查询事务中调用外部 HTTP。共享入口只接受显式 `(media_server_id=None, allowed_tasks=None)`，仍执行 ACTIVE 与跨账号 fail-closed。

- **防歧义源头**：
  1. 同账号禁止创建重叠 `remote_root` 的任务；`[Phase 3]` 路径型驱动 `play_key` 哈希包含 `account_id`；
  2. `:8097` 反代优先利用上游 `Item.Path` 经 `media_servers.path_prefix_map` 映射到唯一 `task_id`（将 `$3` 收窄为单元素数组），从而精确定位归属账号。
- **严禁跨账号排序猜测（Fail-Closed）**：
  - 查询允许作用域内所有匹配行（按 `account_id` 去重最多取 2 个不同账号，如 `SELECT DISTINCT ON (account_id) ... LIMIT 2` 或查询全部活跃命中）：
    ```sql
    SELECT id, account_id, task_id, file_category, size_bytes
    FROM media_files
    WHERE driver_kind = $1
      AND play_key = $2
      AND status = 'ACTIVE'
      AND task_id = ANY($3)
    LIMIT 16;
    ```
  - **判定规则**：
    - 命中 0 行 → 返回 `404`；
    - 全部命中行归属**同一个 `account_id`** → 指向同一网盘账号的同一文件，安全取链；
    - 命中行跨越 **≥ 2 个不同 `account_id`**（存在无法消歧的跨账号 `play_key` 碰撞）→ **严禁按 `last_seen_at` 或 `id` 排序猜测，必须直接拒绝取链（返回 `409 Conflict` / `404`）并触发高优先级冲突告警**。
  - （`:19798` 共享内网模式省略 `task_id = ANY($3)`，但**同样执行跨账号多命中直接拒绝取链**；严格模式按 [Host/CIDR 选择规则](architecture-baseline.md#31-端口物理隔离与信任边界) 使用唯一实例任务集合，未绑定文件 404。）

---

## 4. 核心业务不变量、状态转移与崩溃恢复协议

### 4.1 `media_files.status` 状态转移表

| 当前状态 | `local_rel_path` 含义 | 触发事件 | 目标状态 | 伴随字段与磁盘动作 |
| --- | --- | --- | --- | --- |
| （新建） | 目标路径 | 开始落盘前写入 DB 意向 | `WRITING` | 随后 `tempfile` + `persist_noclobber` 落盘 |
| `WRITING` | 目标路径 | 落盘成功，或遇既有常规文件通过强指纹安全纳管校验（见 §4.5） | `ACTIVE` | `row_version += 1`、`missing_scans = 0`、`last_seen_run_seq = current`（安全纳管时零覆写保留 `mtime`） |
| `WRITING` | → `NULL` | `persist_noclobber` 遇既有文件占用（`AlreadyExists`）且未通过安全纳管校验 | `CONFLICT_CREATE` | `local_rel_path = NULL`、`row_version += 1`，绝不覆盖目标 |
| `ACTIVE` | 旧路径 | 移动前写入 DB 意向 | `MOVING` | `pending_target_path = new_path`、`row_version += 1` |
| `MOVING` | 旧路径 → 新路径 | `renameat_with(NOREPLACE)` 成功 | `ACTIVE` | `local_rel_path = new_path`、`pending_target_path = NULL`、`row_version += 1` |
| `MOVING` | 保留旧路径 | 目标已被占用或不支持非覆盖原语 | `CONFLICT_MOVE` | 保留原 `local_rel_path` 与 `pending_target_path`、`row_version += 1`，不覆盖目标也不删旧文件 |
| 任意持盘状态 | 不变 | 远端同一对象以新 `file_id` 重现（网盘"复制后删旧"）：本轮已消失的行经 `play_key` 或**唯一** `(sha1, size)` 匹配（多候选不猜测），且新 `file_id` 尚无任何行占用（`UNIQUE (task_id, file_id)`） | 原状态 | `adopt_remote_identity` 改写 `file_id` 并刷新远端事实、`row_version += 1`；随后按远端路径照常走移动/内容更新，本地文件与 Emby 条目得以保留而不被删除重建 |
| `ACTIVE` 或 `CONFLICT_MOVE` | 持盘路径 | 完整零报错扫描未见、`delete_protected = FALSE`、`last_missing_run_seq < current` 且 `missing_scans + 1 < soft_delete_scans` | 原状态 | `missing_scans += 1`、`last_missing_run_seq = current`，不计入本次删除预算 `D` |
| `ACTIVE` 或 `CONFLICT_MOVE` | 持盘路径 | 完整零报错扫描未见、`delete_protected = FALSE` 且达到 `soft_delete_scans`，未触发删除预算冻结 | `DELETED` | 仅 `unlink` 持有的 `local_rel_path` 并清理空目录、`row_version += 1` |
| `ACTIVE` 或 `CONFLICT_MOVE` | 持盘路径 | 完整零报错扫描未见、`delete_protected = FALSE` 且达到 `soft_delete_scans`，触发删除预算冻结 | `DELETE_FROZEN` | 不删盘，写入 `pending_deletes (resolution = 'PENDING')`、`row_version += 1` |
| `CONFLICT_CREATE` | `NULL`（从未落盘） | 完整零报错扫描确认该 `file_id` 已在远端消失 | `DELETED` | **绝不触碰磁盘占位文件**，直接标 `DELETED`（`local_rel_path` 保持 `NULL`——领域不变量允许"从未落盘"的 `DELETED` 行无路径）、`row_version += 1` |
| `CONFLICT_CREATE` / `CONFLICT_MOVE` | `NULL` / 旧路径 | 冲突解除（目标空出或远端改名）后下次扫描落盘/移动成功 | `ACTIVE` | 更新 `local_rel_path`、清空 `pending_target_path`、`missing_scans = 0`、`delete_protected = FALSE` |
| `DELETE_FROZEN` | 持盘路径 | 后续扫描远端重新出现同一 `file_id` | `ACTIVE` | 自动置 `pending_deletes` 为 `AUTO_CANCELLED_REAPPEARED`，`missing_scans = 0`、`delete_protected = FALSE`、`row_version += 1` |
| `DELETE_FROZEN` | 持盘路径 | 管理员审批放行且通过 DB + 远端缺失重校验 | `DELETED` | 持锁执行 `unlink` 持有的 `local_rel_path`，置 `pending_deletes` 为 `APPROVED_EXECUTED`、`row_version += 1` |
| `DELETE_FROZEN` | 持盘路径 | 管理员驳回删除（`REJECTED_DISCARDED`） | `ACTIVE` | `missing_scans = 0`、`delete_protected = TRUE`、`row_version += 1`（远端重现或人工解除保护后复位） |
| `DELETED` | 历史路径 | 同一 `file_id` 未来重新出现在远端 | `WRITING` → `ACTIVE` | 重新走写前意向落盘，`missing_scans = 0`、`delete_protected = FALSE` |

### 4.2 删除预算 `N` 与 `D` 计算（视频与元数据分算）

- **基数 `N`**：扫描启动瞬间，统计当前任务内持盘活跃记录（`status IN ('ACTIVE', 'CONFLICT_MOVE')`）数量，拆分为 `N_video`（`file_category = 'VIDEO'`）与 `N_meta`（`SUBTITLE` / `NFO` / `IMAGE`），持久化到 `sync_runs`。
- **净待删数 `D`**：仅统计本次完整零报错扫描中、持盘记录（`local_rel_path IS NOT NULL`）、`delete_protected = FALSE`、**未能通过移动匹配**且已达到 `missing_scans >= soft_delete_scans` 阈值的条目，同样拆分为 `D_video` 与 `D_meta`。
- **冻结判定**：
  - 视频主预算默认触发条件：`D_video > 50` 或 `(D_video > 5 && D_video * 100 > N_video)`（即 > 1%）；
  - 元数据独立预算默认触发条件：`D_meta > 200` 或 `(D_meta > 20 && D_meta * 100 > N_meta * 5)`（即 > 5%）；
  - 两套阈值均可在 `sync_tasks.delete_budget_config` 覆盖；**任一触发即冻结本次任务全部物理删除**，将本次全部待删项写入 `pending_deletes` 并将对应 `media_files.status` 置为 `DELETE_FROZEN`——两步在**同一短事务**内完成（`freeze_together`：逐行按 `row_version` 守卫转 `DELETE_FROZEN`，再以冻结后的版本批量写 `PENDING` 条目；版本已变的候选整条跳过），崩溃绝不会留下没有审批条目的 `DELETE_FROZEN` 僵尸行。

### 4.3 文件重现自动撤销待审批删除

后续任意一次扫描中，若某 `file_id` 在远端重新出现且存在 `pending_deletes.resolution = 'PENDING'` 记录（审批远端复核中发现重现亦同）：
1. 自动将该 `pending_deletes` 记录更新为 `resolution = 'AUTO_CANCELLED_REAPPEARED'`、`resolved_at = NOW()`；
2. 将对应 `media_files` 恢复为 `status = 'ACTIVE'`、`missing_scans = 0`、`delete_protected = FALSE`、`last_seen_run_seq = current_run_seq`、`last_seen_at = NOW()`、`row_version += 1`；
3. 以上两步在**同一短事务**内完成（`cancel_reappeared_together`，按 `row_version` 守卫；行已变则不写、重新决策）；
4. 检查并确保本地 `.strm`/元数据文件存在且内容一致。

### 4.4 删除审批绑定业务版本、远端复核与执行前重校验

管理员提交审批放行（按 `sync_run_id` 整批或指定 `pending_delete_ids`）时，必须按以下顺序执行：
1. 获取该任务的 `PgAdvisoryLockGuard`（与同步运行、任务配置修改互斥）；
2. 逐条执行 **DB 因果与精确版本重校验**：
   - `pending_deletes.resolution == 'PENDING'`；
   - `sync_tasks.local_root == pending_deletes.local_root_snapshot`（任务根目录未发生漂移）；
   - `media_files.status == 'DELETE_FROZEN'`、`media_files.row_version == pending_deletes.expected_row_version`、`media_files.last_seen_run_seq < pending_deletes.sync_run_seq`（基于严格单调 `run_seq` 与行版本确认冻结后无任何变更或重现）；
   - `media_files.local_rel_path == pending_deletes.local_rel_path`（非空且一致），且同任务下无其他持盘记录占用该路径；
   - 目标路径经 `dirfd` + `O_NOFOLLOW` 校验严格位于 `local_root` 内。
   - 只有已确认的业务版本、路径、状态失效才进入 SKIPPED_STALE；文件读取或路径占用查询的数据库/领域还原错误以类型化 Db 错误中止本轮审批，当前及尚未处理的有效条目保持 PENDING，不修改 DELETE_FROZEN 媒体行，不删盘。即使下一次数据库写入已恢复，也不得将读取故障当作业务失效关闭审批；故障排除后可对同一条目重试。
   - 无 `sha1` 条目的父目录经 `cloud_dirs.remote_rel_path` 快照反查（根目录在 BFS 开始时即以 `remote_rel_path = ''` 入表）；父目录未知时**仅该条**置 `SKIPPED_STALE`，批次继续。
3. **事务外远端缺失复核（防止冻结后文件已在网盘恢复）**：
   - 在打开的 PG 事务外，默认对通过 DB 重校验的条目按 `list_qps` 限流复核远端状态。115 开放平台**没有**单文件信息接口（Wave 0 核实），复核统一使用 `GET proapi.115.com/open/ufile/search?search_value=<sha1>&cid=<remote_root_id>&fc=2` 后按 `file_id` 过滤（`search_value` 支持 sha1；实测索引在移动/改名后约 1 秒内更新，偶发空响应体由驱动层自动重试一次，连续两次空体按 `Protocol` 错误处理并**中止本轮复核**（绝不视为"已不存在"）；`sha1` 为空的记录退回列举其 `parent_id` 目录查找 `fid`），确认该 `file_id` 仍不存在或已移出任务 `remote_root_id`（若发现已在任务内重现，**仅该条**立即中止删除并置 `AUTO_CANCELLED_REAPPEARED`，其余条目继续）；仅在管理员显式携带 `skip_remote_recheck = true` 时才跳过远端复核。
   - SHA1 搜索的否定结论必须具有完整性证据：原始满页、转换丢行或其他截断结果未命中目标时，中止本轮剩余复核，当前与未复核条目保留 PENDING、媒体行仍为 DELETE_FROZEN，供恢复后再次审批；不进入 SKIPPED_STALE 或 unlink。有效命中可直接取消该条删除；仅完整结果未命中才可进入执行集合。
   - 每次搜索/列举及鉴权重放均独立获取配额，只有真实成功响应才反馈成功；实际 429 打开 SyncBreaker 并按同一期限写入 `sync_cooldown_until`，当前及未验证条目保持 PENDING。配额本地拒绝不发 HTTP、不重复计 429；协议/鉴权失败或取消释放半开探测占用，不谎报成功，允许后续探测/一次鉴权重放。审批启动读取持久冷却，仅用于打开关闭态，避免旧读取覆盖并发冷却。
4. 通过全部校验后，经 `dirfd` 执行本地 `unlinkat`（`ENOENT` 视作已删除）与受限空目录清理，随后在**同一短事务**内更新 `media_files.status = 'DELETED'`（保留 `local_rel_path` 供审计）、`row_version += 1` 与 `pending_deletes.resolution = 'APPROVED_EXECUTED'`（`approve_together`，行守卫未命中则整体不写、条目按 `SKIPPED_STALE` 关闭）；驳回同样单事务落地 `ACTIVE` + `delete_protected = TRUE` 与 `REJECTED_DISCARDED`（`reject_together`）。未通过重校验的条目严禁删盘，标记为 `SKIPPED_STALE` 并记录审计日志。

### 4.5 写前意向（Write-Ahead Intent）、安全纳管与崩溃恢复协议

在「保护未受管异内容文件（如 Emby 刮削生成的 NFO/图片）」与「清库重扫 / 删建任务时 `.strm` 与一致元数据零覆写平滑恢复」之间，采用**写前意向 + 强指纹安全纳管**组合契约：

- **强指纹安全纳管条件（适用于无 DB 意向的清库重扫/重建任务，及 `WRITING` 崩溃残留校验）**：
  - 前提：本地目标路径经 `dirfd` + `O_NOFOLLOW` 验证为**常规文件（非符号链接）**，且当前任务内无其他受管记录占用该路径；
  - **`.strm`（视频）**：本地文件字节内容**完全等于**本文件应生成的规范 Vane 单行 URL（`http://<internal_host>:19798/p/{driver}/{play_key}.{ext}`，允许匹配已配置的 `internal_base` 别名）→ 直接纳管为 `ACTIVE`，**零覆写、保留 `mtime`**；
  - **元数据（字幕 / NFO / 图片）**：**仅当远端提供有效非空 `sha1`** 且本地文件计算出的 `(size_bytes, sha1)` 与远端**完全一致** → 直接纳管为 `ACTIVE`（免重下、保留 `mtime`）；若远端无 `sha1`，或大小/哈希任一不符（如 Emby 自行生成的同名不同内容 NFO/海报）→ 严禁纳管、严禁覆盖，转 `CONFLICT_CREATE`（`local_rel_path = NULL`）。
- **新建（`WRITING` 意向）**：
  1. 写盘前先在 DB 写入 `status = 'WRITING'`、`local_rel_path = target_rel_path`（受 `uq_media_files_owned_local_path` 保护）；
  2. 通过 `tempfile`（`.vane.tmp.*`）+ `persist_noclobber` 落位；若返回 `AlreadyExists`，按上述「强指纹安全纳管条件」判定——通过则直接收敛为 `ACTIVE`（不覆写磁盘），不通过则转 `CONFLICT_CREATE`（`local_rel_path = NULL`）；
  3. **崩溃恢复**：若下次扫描发现残留 `WRITING` 行，磁盘无 `target_rel_path` 时重新写入并转 `ACTIVE`；磁盘已有文件时按上述强指纹条件收敛为 `ACTIVE` 或转 `CONFLICT_CREATE`。
- **移动（`MOVING` 意向）**：
  1. 移盘前先在 DB 写入 `status = 'MOVING'`（保留 `local_rel_path = old_path`，写入 `pending_target_path = new_path`）；
  2. 执行 `renameat_with(NOREPLACE)`，成功后提交 `local_rel_path = new_path`、`pending_target_path = NULL`、`status = 'ACTIVE'`；
  3. **崩溃恢复**：下次扫描发现残留 `MOVING` 行：若 `old_path` 仍在且匹配原记录强指纹 → 移盘未发生，回 `ACTIVE` 旧路径并按当前远端路径重新执行移动；旧路径为外来内容或不可验证对象时保留对象并记 `CONFLICT_MOVE`，不把它恢复为受管文件；若 `old_path` 已不在且 `new_path` 为常规文件且**通过上述强指纹校验** → 移盘已完成，直接收敛为 `local_rel_path = new_path`、`status = 'ACTIVE'`；若 `old_path` 已不在而 `new_path` 上的文件**指纹不符**（外来文件恰好占用目标）→ **严禁纳管、严禁触碰目标**：远端仍在时置 `CONFLICT_MOVE` 并回退为新建流程（`WRITING` → 目标被占则 `CONFLICT_CREATE`），远端已消失时直接 `DELETED`（`local_rel_path = NULL`）；两者均不在 → `DELETED`。"仅存在常规文件"绝不足以判定移盘完成——纳管后紧随的内容校验会用替换式 `rename` 覆盖它。残留 `WRITING` 行的父目录尚未创建（`ENOENT`）视同目标缺失。
- **当前对象归属**：强指纹同样约束普通内容更新、移动源和物理删除，使用操作前已登记的内容事实，而非即将写入的新 SHA1/播放键。外部改写/替换不因路径登记而继续获得覆盖/移动/删除授权；无 SHA1 元数据也不能猜测。更新失败不刷新内容事实；移动冲突保留原路径与目标；删除冲突不转 `DELETED`，审批不转 `APPROVED_EXECUTED` 或 `SKIPPED_STALE`，仍为 `PENDING`。缺失可重建/幂等删除，与待写目标字节一致可零写入收敛。检查与 syscall 之间的外部写者竞争边界见 architecture §6.4。
- **物理删除**：自动与审批删除共用 `unlink_owned`，先以原记录强指纹校验当前对象；校验失败返回类型化 `LocalOwnershipConflict` 且不清理目录。本地 `unlinkat` 视 `ENOENT` 为幂等成功，再提交 DB `status = 'DELETED'`；若删盘后、提交 DB 前崩溃，下次扫描遇 `ENOENT` 自动收敛为 `DELETED`。残留 `.vane.tmp.*` 在同步遍历对应目录时顺带清理。

---

告警工作器用 `FOR UPDATE SKIP LOCKED` 在同一条语句中选取满足业务条件且冷却到期的行并领取 15 分钟。确认送达时根据实体 ID 和领取时写入的期限执行比较更新，再将冷却延长至 24 小时。另一进程或重启后的工作器可以继续处理已到期的领取，过时的回执无法覆盖后续领取。详见 [architecture.md §7.6](architecture-baseline.md#76-无人值守告警)。

## 5. 并发锁与连接守卫契约

`media_servers` 的 PATCH 读取与完整写回必须位于同一 `SELECT FOR UPDATE` 行锁事务；不能用事务外的旧实体补齐未提交字段。该行锁同时与 DELETE 互斥；未命中不写入，返回 404。路由修订触发器和更新同事务提交，回滚不留下额外修订，路由重载只在提交后进行。

同步及删除审批使用受限 blocking worker 执行磁盘操作，已派生的闭包持有任务锁租约与文件操作准入许可。取消异步调用不能提前释放这两项资源；最后一个磁盘操作完成后销毁锁会话，避免与下一轮同步、审批或任务修改交错。无未完成磁盘操作的正常路径继续显式 `unlock()`，其余取消路径仍按 §5.2 分离连接。

### 5.1 Token 轮换乐观锁（`accounts.token_version`）

pending 新凭据的选择、重试及移除与刷新共用账号互斥；CAS 冲突后须成功读到更高版本赢家才丢弃缓冲与加密恢复记录，版本回退拒绝恢复。若远端拒绝的是尚未持久化的新对，返回可重试 `PersistencePending`，不能因数据库 token 字符串不同就退回旧对；待 CAS 成功后才允许对新版本再刷新。新对在首次 CAS await 前写入 `data_dir/token-recovery`，启动先重放 CAS；确认账号删除则清理记录、不创建账号。恢复目录的独占锁在最后一个日志所有者释放时显式解除，旧描述符副本不延长所有权；密钥、原始版本、文件权限及故障边界见 architecture.md §5.1。

**严禁在打开的 PG 事务内调用外部 HTTP `/open/refreshToken`**。CAS 落盘时 `VersionConflict` 不覆盖，确认版本推进后采用赢家；DB 瞬断时有界退避重试，耗尽后同时保留内存与加密恢复记录，下次加载或重启时重试持久化。播放、同步及审批调用方取消不取消 TokenOrchestrator 自有注册表中的刷新；统一停机截止时间到达时才 abort/join，完成后才关锁池/查询池。Wave 0 实测：刷新返回**全新**的双 Token（`expires_in = 7200`），旧 `refresh_token` 立即作废但其重放与数秒内的再次刷新均返回 `40140117`（故该码须先重读 `token_version` 再决定是否冷却，见 architecture.md §5.2）；**旧 `access_token` 在刷新后仍有效直至自然过期**，因此无需为播放通道做令牌切换同步。编排层在事务外完成刷新后，通过短事务提交：

```sql
UPDATE accounts
SET credentials_enc = $2,
    token_version = token_version + 1,
    updated_at = NOW()
WHERE id = $1 AND token_version = $3;
```

### 5.2 会话级 Advisory Lock 守卫（`PgAdvisoryLockGuard`）

PostgreSQL 会话级锁绑定在具体数据库会话上，而 `sqlx::pool::PoolConnection` 直接 `Drop` 只会归还连接池而不关闭会话，极易造成锁泄漏或同会话重入。必须遵守以下契约：

1. **连接资源隔离**：组合根只创建一份 `PgLockManager` 并克隆给同步、事件、预热、管理操作、启动恢复和令牌编排器。普通查询池上限 10；后台锁池上限 4；令牌刷新锁池独立上限 2，总上限 16 条/进程。先获取进程级准入，再占用锁会话；阻塞准入等待不占数据库连接，try-lock 在容量满时立即返回忙（管理端沿用 `409 task_busy`）。后台工作持锁时仍可查询、提交进度和刷新令牌。此限额是每进程的，跨进程互斥仍由 PG advisory lock 保证。
2. **禁止直接在 `&PgPool` 上执行会话级加锁**：所有加锁统一通过 `PgAdvisoryLockGuard` 从连接池取出并独占持有一条**固定 `PoolConnection<Postgres>`**。
3. **64 位确定性锁键命名空间（推荐实现）**：会话锁使用单参数 `pg_try_advisory_lock(key::bigint)` / `pg_advisory_lock(key::bigint)`，事务互斥使用对应的 `pg_advisory_xact_lock`；锁键采用「高 8 位域标签（`0x01` = `sync_task`、`0x02` = `account_token_refresh`、`0x03` = `prewarm`、`0x04` = `account_events`、`0x05` = 全局 `sync_roots`）+ 低 56 位实体 UUID 的 BLAKE3 确定性截断」，避免 32 位哈希碰撞与跨业务域串锁；任务级锁由同步运行、删除审批及 `sync_tasks` 管理变更共享。创建任务及更改无记录任务归属时，以固定 nil UUID 作为 `sync_roots` 实体键，在同一短事务先取 `pg_advisory_xact_lock`、再读全量根目录并完成校验与写入，事务结束自动释放，不依赖单任务锁解决跨任务交错。预热每个步骤以独立 `prewarm` 域锁防多实例并发，不占用同步任务锁；配置更新用 `sync_task` 锁和 `generation` 使旧工作失效。同步、预热及事件采集工作器为了执行互斥，可在外部 HTTP 期间持会话锁，绝不打开事务。管理端事件凭据验证的 OpenAPI/Cookie 探测在 AccountEvents 锁外完成，仅落库阶段加锁并二次验证账号。
4. **管理操作非阻塞准入**：任务 PATCH/DELETE、预热配置/手动排队、事件启停/保存用 try-lock，锁忙立即返回 `409 task_busy`。`with_try_lock` 先捕获操作结果，再显式解锁，最后透传成功或错误；普通验证/数据库错误不能依赖 Drop 关闭连接。
5. **显式确认解锁**：正常退出必须调用 `guard.unlock().await`，在同一条固定连接上执行 `pg_advisory_unlock(...)`；**仅当确认返回 `true` 后，才允许将该连接归还连接池**；服务端返回 `false`（会话已不持有该锁，守卫无法解释此状态）与 RPC 出错同样走下条的 `detach` 路径，绝不回收会话。
6. **取消 / 超时 / Panic / 停机兜底**：
   - 守卫在发送获取锁 SQL **之前**即进入 armed 状态，覆盖等待加锁、服务端已加锁但响应未读到、SQL 错误/超时等窗口；只有 try-lock 明确返回 false 或确认解锁成功才回收连接。
   - 若 `PgAdvisoryLockGuard` 在未确认解锁的状态下被 `Drop`（例如请求/任务被 `select!` 取消、Panic、解锁 RPC 超时或出错），**严禁将该连接归还连接池**——必须立即调用 `conn.detach()` 并关闭底层连接（交由后台短超时 close 或直接丢弃底层 socket），迫使 PostgreSQL 服务端立即销毁会话并释放锁。
   - 优雅停机先关闭 `RunRegistry` 准入，再停止并汇合生产者；监听器、生产者、运行排空、最后配额写回与关池共享信号时刻起的 5 秒截止时间。超时异步任务 `abort` 后 join，守卫 `Drop` 分离会话，PostgreSQL 在会话销毁时释放锁；已开始的 blocking 文件操作继续持有租约直至操作完成，不能为满足时限提前解锁。准入被拒时，`ReservedRun::abandon` 在任务锁内将新预约的 RUNNING 行记为 ABORTED_ERROR，然后显式解锁；已有 PAUSED_COOLDOWN 不改状态，以便重启后恢复。写库失败或强制中止仍由启动恢复核对孤儿状态。`graceful_shutdown_aborts_long_runs_and_leaves_no_advisory_lock` 与停机交错测试验证锁释放、拒绝派发和统一预算。

---

## 6. 部署与备份恢复运维基线

预构建镜像安装包和发布规则见 [镜像部署](../deploy-images.md)。镜像部署沿用本节 PostgreSQL 18、维护/运行身份隔离及备份恢复约束；包内 `vane` 和 `migrate` 始终使用同一个 digest。

根 Compose 与 fnOS 分开初始化/维护身份和运行身份。原 `VANE_PG_USER`（fnOS 固定 `vane`）及 `VANE_PG_PASSWORD` 保留给 PostgreSQL 初始化、备份恢复及一次性 `migrate` 服务；常驻 Vane 只取得固定角色 `vane_runtime` 的独立 `VANE_PG_RUNTIME_PASSWORD`，以 `PGPASSWORD` 传入。两份密码必须不同；命令在环境值相同时拒绝执行。数据库 URL 只含用户、主机、端口和库名，特殊字符不参与 URI 解析，不做百分号编码。手工 `.env` 中含 `$`、`#` 或空格的值用单引号保护，内含引号按 Compose dotenv 转义规则处理。直接配置完整 URL 仍受支持，显式 URL 密码优先于 PGPASSWORD；维护配置应使用独立 PGPASSWORD，勿同时设置不同值。

`vane migrate` 仅从 `VANE_DATABASE_URL`/`PGPASSWORD` 连接，检查 PG 能力并执行嵌入迁移；提供 `VANE_PG_RUNTIME_PASSWORD` 时，在迁移成功后用事务创建/更新运行登录及授权。它不读取应用配置、主密钥或媒体目录，也不启动调度/网盘请求。Compose 等待该服务成功退出才启动 Vane；该服务只连接 backend，不挂载现有数据/媒体卷。运行角色无 SUPERUSER/CREATEDB/CREATEROLE/REPLICATION/BYPASSRLS、角色成员关系及对象所有权，获得 public 表 DML、序列读取/使用、函数执行和 schema USAGE；迁移历史只读。每次迁移后重新授权，覆盖新增表。已有同名角色若有高权限、所有权或 CREATE 权限则拒绝，保留原状态，由维护者核查冲突，不自动撤权。

常驻进程启动只在已应用版本集合、成功标记、校验和全部精确匹配时跳过迁移 DDL；缺失、脏记录、额外版本或校验和变化仍拒绝通过。受限账号不能自动修补新表或迁移历史，须先执行维护命令；直接部署仍兼容具备迁移权限的显式账号，但不再是 Compose 默认值。执行迁移使用独立会话，失败或取消时关闭连接，避免 SQLx 校验失败后将持有迁移锁的会话归还池。

已有部署升级须保留原 `.env`、数据库卷、data_dir 与主密钥，只新增一份随机运行密码；不重新运行 init.sh，不修改旧初始化密码。先备份、构建匹配镜像并停止旧 Vane，再执行 `docker compose run --rm migrate`，成功后 `docker compose up -d vane`。迁移失败时保持旧卷排查；修改 POSTGRES_PASSWORD 不会重置旧卷角色密码，禁止删卷解决。运行密码轮换也需先停 Vane、更新配置、执行 migrate，再重建 Vane。具体命令见 [fnOS 升级](../deploy-fnos.md#6-持久化备份与更新)。

- **网络与卷挂载隔离**：
  - Docker Compose 中 `postgres:18-alpine` 与一次性 migrate 仅连接内网桥接网络，**严禁向宿主机暴露 `5432` 端口**。
  - **PostgreSQL 18 卷挂载路径变更**：`postgres:18-alpine` 官方镜像默认 `PGDATA=/var/lib/postgresql/18/docker`、`VOLUME /var/lib/postgresql`。Docker Compose 必须将持久化卷挂载至 **`/var/lib/postgresql`**（切勿沿用 PG ≤ 17 的 `/var/lib/postgresql/data`，以免容器启动失败或数据写入匿名卷丢失）。
- **正确的备份与恢复配对**：
  - **推荐（单库归档 + 跨大版本迁移）**：
    - 备份：`pg_dump -Fc -d vane -f vane.dump`（自定义二进制归档）；
    - 恢复：`pg_restore --clean --if-exists -d vane vane.dump`（重建空库后恢复；若需保留角色/全局对象，额外用 `pg_dumpall --globals-only > globals.sql` 备份并用 `psql -f globals.sql` 先行导入）。
  - **全实例纯文本 SQL 备份**：
    - 备份：`pg_dumpall > all.sql`；
    - 恢复：**必须使用 `psql -f all.sql`**（`pg_dumpall` 输出纯文本 SQL，不能使用 `pg_restore` 恢复）。
- **异库恢复演练（T3.3 已实测）**：`pg_dump -Fc` 归档内无任何明文凭据；`pg_restore --no-owner` 到同实例的另一数据库后，用**备份的 `master.key`**（或同一口令 + `master.salt`）启动第二个 `vane` 实例即可解密 `accounts.credentials_enc` / `media_servers.api_key_enc`（同步列举、取链 302、刷库均正常）。若以另一种 kdf 模式的密钥打开，启动即 `ERROR media server api key cannot be decrypted … master key mode mismatch` 并禁用该实例路由，所有凭据读取在 0.5 s 内报 `envelope was sealed with high-entropy (0x01), running key is passphrase (0x02); migrate the key mode to decrypt`，绝不降级或部分解密。
- **加密主密钥与 Salt 同步备份（强要求）**：数据库备份**必须同时离线安全备份凭据加密材料**（`VANE_MASTER_KEY` 环境变量值，或数据目录自动生成的 `0600` 随机密钥文件；若采用人工口令 + `Argon2id` 模式，须一并备份数据目录下的 `master.salt`）；缺失加密材料将导致恢复后的 `accounts.credentials_enc` 与 `media_servers.api_key_enc` 永久无法解密。

备份工具继续在 postgres 容器内使用维护身份，不依赖常驻 Vane 的权限。单库归档不创建全局角色；正式恢复可由维护身份以 `--no-owner --no-acl` 还原，随后用匹配版本的 migrate 重建运行角色/授权。配套当前原型在启动 core 前还须执行 `vane prepare-recovery --restore-id <本次保存的新 UUID>`，按[恢复准入](../recovery-admission.md)核验并明确开放后台写入；旧二进制的命令能力须按其版本确认。隔离 `verify-restore` 仍只检查数据和密钥，不代替迁移与运行权限验证。回退保留新角色及原卷，按匹配版本恢复原配置；不得通过撤销维护账号或删除卷实施回退。

### 6.1 Compose 在线备份与隔离恢复演练

在运行 Vane 的 Compose 项目目录执行以下命令。宿主机需要 Python 3.7+、Docker Compose 和本机 Docker 引擎。`create` 使用运行中的 `postgres`、`vane` 服务及仓库 Compose 约定的环境变量。自定义项目名或配置文件沿用部署时的 `COMPOSE_PROJECT_NAME`、`COMPOSE_FILE`。请将示例路径换成自己的私有备份盘。

```sh
docker build -t vane:restore-check .
bundle=$(./deploy/backup.py create /volume1/backups/vane) &&
    ./deploy/backup.py drill "$bundle" --image vane:restore-check
```

每次 `create` 都建立独立的 `0700` 目录，文件权限为 `0600`。`vane.dump` 是整库的 PostgreSQL 自定义归档。`manifest.json` 最后写入，含归档 SHA-256、密钥模式、SQLx 迁移版本及校验和、账号数、媒体服务器数、任务数、`account_event_sources` / `task_event_jobs` / `task_prewarm` 记录数和按审批状态分组的记录数。0019 起新增 `inventory.organizer`：按已存在的 0019–0022 分别计数规则、预演、执行日志、checkpoint、控制事件、完成快照及同步请求，不在旧结构查询尚不存在的表。清单查询与 `pg_dump` 共享同一个只读快照，备份期间可继续同步。媒体挂载目录与部署配置需单独备份。

| 部署时的主密钥 | 备份目录内的材料 | 演练时提供 |
| --- | --- | --- |
| 自动生成 | `keys/master.key` | 备份目录即可 |
| `hex:` 或 `base64:` | 仅记录密钥模式 | 从独立保管处取回原始 `VANE_MASTER_KEY` |
| 人工口令 | `keys/master.salt` | 原口令 |

将包含 `master.key` 的备份放在加密介质上，持有这份目录即可解密凭据。环境密钥和口令由演练命令从终端隐藏输入，也可由密钥管理器注入 `VANE_MASTER_KEY` 环境变量。备份盘迁到新主机后，保留目录权限并让执行演练的用户能够读取这些文件。

`drill` 可独立于原部署运行。先准备 `postgres:18-alpine` 和含 `verify-restore` 命令的 Vane 镜像。仓库默认使用 `vane:local`，也可用 `drill "$bundle" --image <镜像名>` 指定。脚本先校验归档，再创建无外网、无端口发布的 PostgreSQL 18 容器，在新卷中以单个事务恢复，逐项比对清单。随后一次性 Vane 容器只读挂载 `keys/`，通过隔离数据库的回环地址解密并校验全部账号、媒体服务器凭据与事件源 Cookie；事件源无论是否启用均须通过 `RowAad::EventCookie` 及 Cookie 格式验证。演练结束会清理临时容器和卷。源库与生产媒体目录均不参与演练。

恢复镜像的 `verify-restore` 还会按迁移版本只读校验整理记录：规则/预演/执行日志经领域构造及摘要认证，初始 checkpoint 完整快照、后续修订连续性及最新审计与 journal 绑定一致；完成记录必须对应完整的目录请求，交接摘要与原固定同步运行绑定一致。它不会规范化 RUNNING/IN_FLIGHT、清除取消标志或继续写入，也不会迁移、补齐缺失请求或启动派发。0020 的旧 OFFLINE 日志可在没有 0021 控制列时直接验证；原结构及状态保持不变。错误只输出固定脱敏分类。

退出码为零表示归档、清单和凭据均已验证。旧脚本生成的清单缺少事件源、事件任务、预热三项计数时，新脚本会拒绝通过演练，应使用对应旧版本演练或重新生成完整备份。format=1 的旧清单没有 `organizer` 字段时不虚构该项计数，整理领域校验仍按还原库的迁移版本运行；新备份必须生成完整整理计数。库内没有任何凭据时，脚本会报告缺少可验证的样本并以非零退出。离线解密验证的是备份时的凭据；正式接管时，若 115 已轮换该快照中的 Refresh Token，需重新授权。

0.3.0 继续使用上述 11 张持久化表（核心 10 表 + task_prewarm）；Sidecar 在线节点与快照健康时间只保存在进程内，不引入节点表、Redis 或第二份配置事实源。阶段门禁见 [Phase 3 验收](../history/acceptance/acceptance-phase3.md)。

2026-12-04 新增的 [Web 日志面板](../operations-p2.md#web-日志面板)同样只使用有容量上限的进程内缓存，不添加日志表，不混入 `sync_runs`；数据库备份与运行历史清理不包含近期服务/播放日志。

## 7. 事件同步与手动扫描范围（迁移 0009）

`sync_runs.scope_path TEXT NULL` 永久保存手动 FULL 的相对目录，空串明确代表任务根；旧记录/其他模式为 NULL。初始断点与运行同时写入，终态清理断点时不清除此列。新 FULL 无明确 target 的断点不能续扫。预算基数、缺失候选、孤儿意向与目录淘汰都只包含选定目录的子路径，使用 `starts_with(path, scope || '/')`，不使用未转义 LIKE。

`account_event_sources` 每账号一行（账号删除级联）。字段：`cookie_enc BYTEA`、`generation BIGINT`、`enabled BOOLEAN`、完整窗口 `snapshot JSONB`、去重用 `partial_snapshot JSONB`、持久化 `coverage_gap BOOLEAN`、`last_poll_at`/`last_success_at`/`next_poll_at`、`issue_code VARCHAR(64)` 及创建/更新时间。Cookie 使用独立 `RowAad::EventCookie`（`vane/event_cookie/{account_id}`）；不能与 accounts.credentials_enc 互换。UID 的账号身份必须匹配 OpenAPI probe，API 不序列化密文或明文。generation 在换凭据、启停时递增，采集完成必须匹配当前 generation 和 enabled 才提交。

`task_event_jobs` 字段：UUID id、task_id、字符串 file_id、归一化 hint JSONB、generation、pending、needs_review、issue_code、next_attempt_at、last_run_id 及创建/更新时间。唯一键 `(task_id,file_id)` 合并同对象线索，新线索递增 generation；旧处理结果只允许匹配 generation 的更新，不能清除更新后的 pending。`last_run_id` 引用运行，引用的运行删除时置 NULL；任务删除时级联。成功且无提示的项 7 天后清理，待核对记录保留至管理员处理。聚合计时与运行关联扩展见下一节。

完整采集在一个短事务中锁定 source 版本、批量 UNNEST 派发提示到该账号任务、更新 snapshot 与成功时间。网络采集和对象当前状态查询均在事务外。失败/重复页不更新快照或成功时间。截断仅更新 partial_snapshot 并原子派发已见变化，完整 snapshot 和成功时间保持；不会根据不完整前缀派发消失提示。记录消失仅生成复核提示，不代表文件删除。

`SyncRunMode::Event` 对应 `EVENT`。`EventIssue` 为状态事实源：AUTH_REQUIRED、RATE_LIMITED、UPSTREAM_UNAVAILABLE、COVERAGE_LIMIT、MANUAL_REVIEW、WORK_LIMIT、RECONCILE_FAILED。事件只驱动受限的新增/移动/更新，不推进 missing_scans，不创建删除候选。完整缺失对账需管理员手动扫描所选目录。

账号事件锁域为 `0x04 AccountEvents`，用于采集、凭据轮换与启停；执行每个目录核对时再持任务锁。停用/轮换在账号锁后生效，已开始的任务遵循任务取消接口。无嵌套数据库事务或事务内网络访问。

观察窗口为最近 24 小时，连续离线超过窗口置 coverage_gap，下一次完整采集不自动清除此历史缺口提示。管理员手动核对后可 PATCH 事件源带 `acknowledge_gap: true` 明确确认提示；不扫描或修改文件。迁移 `0014_event_observability.sql` 增加 `coverage_checked_at TIMESTAMPTZ NOT NULL DEFAULT NOW()`，升级按 `COALESCE(last_success_at,created_at)` 回填；创建源、完整采集或确认缺口更新此检测起点，部分采集和失败不更新。每轮事件调度先对所有已配置源检查超时，包括从未成功和已停用的源；确认后仍离线满 24 小时才重新置位。

`0014` 同时增加事件源 `auth_alert_after` / `coverage_alert_after` 和任务 `event_review_alert_after`（均为可空 TIMESTAMPTZ），复用 15 分钟领取、24 小时成功冷却和期限比较更新，三类条件独立；`task_event_jobs_review_idx(task_id) WHERE needs_review` 支持积压聚合。Cookie 更新清除授权告警期限；缺口确认清除缺口告警期限，新缺口重新允许告警。指标查询仅批量取无凭据的源摘要和任务计数，详见 [P0 运维](../operations-p0.md)。

## 8. 事件批次与请求观测（迁移 0010）

`task_event_jobs` 新增 `pending_since` / `observed_at TIMESTAMPTZ NOT NULL`，保存本次积压开始时间和最近提示时间。待处理项收到新提示保留最早积压时间；已完成项再次入队时重置。显式重试重置积压时间、递增 generation，并将 observed_at 设为已满足安静窗口，不额外等待自身的聚合延迟。同任务下按提示的目录 ID 分组（目录对象取 file_id、文件取 parent_id）；MAX(observed_at) 安静 15 秒或 MIN(pending_since) 已达 120 秒时可调度，仍须 next_attempt_at 到期。提示只用于调度分组，处理范围必须由当前对象位置与实时祖先链验证。索引 `(task_id,pending_since,id) WHERE pending=TRUE` 支持最老积压排序。每账号每轮最多 2 个任务、总计 64 条；有 RUNNING/PAUSED_COOLDOWN 的任务排除，沿用原恢复入口。

新增 `run_generation BIGINT NULL`、`run_directory_id VARCHAR(64) NULL`、`run_requires_review BOOLEAN`、`run_known BOOLEAN`（后二者 NOT NULL，默认 false）。批次在任务锁内先持久化 EVENT 运行及完整选择断点，再关联任务提示的受理版本；任何网络列举在关联完成后才开始。关联写入失败尝试终结空运行；进程若在两步之间崩溃，恢复仍只处理断点所选范围，未关联提示留待下轮重复核对，不会被错误确认。PAUSED_COOLDOWN 保留关联，重启后由调度器续跑，事件工作器从终态结果确认。完成时只有 generation 等于 run_generation 才清除 pending；新提示或显式重试递增版本后，旧批次仅释放关联。每轮最多收尾 128 项。

`sync_runs.stats` 增加 `directory_requests`（实际目录请求尝试数）、`event_hints`（批次提示数）、`event_merged`（完整无截断列举省去的重复核对数），以及内部结果 `event_outside_directories`（字符串目录 ID 数组，逐提示判断跨根）。恢复时 event_hints/event_merged/越界结果/截断数按本次重核验重置，directory_requests 累加已持久化尝试数。计数属于观测信息，不作为断点事实或删除依据。迁移 `0013` 起，账号列表快照、账号事件详情与任务事件详情均从 `task_event_totals` 读取持久化 EVENT 累计，以 PostgreSQL numeric 聚合后转十进制字符串输出；历史清理不减少累计值，无累计记录时返回字符串 `"0"`，合并收益仅在 COMPLETED 的运行中累计。账号快照先分别按账号汇总队列与累计表，再连接账号，避免多任务或多条队列记录放大计数。面板最长等待取 pending 的最早 pending_since，队列空时为 null。所有聚合网络调用与队列收尾均不在打开的数据库事务内执行。


## 全局应用设置（0015）

`application_settings`：`id UUID PRIMARY KEY DEFAULT uuidv7()`、`key VARCHAR(64) UNIQUE NOT NULL`、`value TEXT NOT NULL`、`updated_at TIMESTAMPTZ NOT NULL DEFAULT now()`。`open115_app_id` 读写均验证正十进制 `u64`，持久化和 Admin JSON 按字符串传递。该键为 App ID 的唯一配置来源，不读取 CLI/TOML/环境，也不写回本地配置；无该键或删除后停用新的 OpenAPI 授权会话。单条 UPSERT 原子保存；生成扫码会话时读取已提交值，网络调用位于事务之外。详见 [设置接口](../open115-account-settings.md)。

该表随完整 `pg_dump` 备份/恢复；备份清单在迁移 0015 存在时额外记录设置的键值并在隔离恢复时核对，兼容旧版无此表的备份；账号资料与独立的 115 云下载配额均为可重新读取的有界内存缓存，不新增资料表，不要求备份。云下载配额不写入接口限流状态表 `account_quota_states`，不依赖事件 Cookie；接口与缓存契约见 [账号资料与云下载配额](../open115-account-settings.md)。


## 10. 115 真实身份绑定与双凭据原子保存（迁移 0016）

`account_115_identities` 每账号一行：`account_id UUID PRIMARY KEY REFERENCES accounts ON DELETE CASCADE`、`user_id VARCHAR(32) NOT NULL`（1–32 位十进制数字字符串）、`last_auth_session_id UUID NULL`、`created_at/updated_at TIMESTAMPTZ`。不从账号别名或未经验证的 Cookie 回填 UID；迁移后的旧账号保持未绑定，直到成功探测且凭据版本未变时固定身份。UID 一经绑定不能通过重授覆盖。

一次扫码的全部外部调用在事务外；保存时按 `AccountEvents → AccountTokenRefresh` 取得会话锁，再 `SELECT accounts FOR UPDATE`，检查实际 UID、捕获的 OAuth 版本及事件 generation。新账号和配额、身份、Cookie 行同事务创建；旧账号两份凭据同事务更新，失败整体回滚。锁等待设为 5 秒、单语句期限 15 秒。`last_auth_session_id` 使提交回执丢失后的重试幂等；已成功会话重复保存不再次轮换版本。保存前会话可取消，进入保存则必须等提交结果。

独立 Cookie 更新同样锁账号行并检查 token_version/generation；仅 OpenAPI 重授在绑定 UID 存在时校验实际身份并以版本守卫更新，保留 Cookie。未绑定账号的旧重授路径先锁账号行再查身份，避免并发身份绑定被旧语句快照绕过。正常刷新使用原有 token_version 守卫，不改变已固定的身份。

整库 `pg_dump` 包含此表；备份脚本在迁移 0016 存在时于同一快照记录 `account_115_identities` 行数，并在恢复时比对。兼容不含此清单字段的旧备份。临时授权会话只在进程内存中，不进入备份。详细 API 与失效边界见[一次扫码方案](../open115-single-scan-auth.md)。


## 11. 日常策略覆盖（迁移 0018）

复用 `application_settings` 的 `notifications`、`playback_rules`、`direct_link_rewrites`、`retention` 四个键。行不存在才回落当前启动值；关闭/空数组/0 为有效覆盖。行 UUID 是该组乐观版本，每次保存替换 UUID；通知整组为主密钥 AEAD 密文 `sealed:1:<hex>`，AAD 绑定通知命名空间与 UUID，其余为受领域构造校验的 JSON。

短事务先锁 `route_config_state` 单行，再检查该键 UUID 并写入/删除；迁移 0018 的触发器在同一事务提升持久化修订。通知加密和所有 HTTP 均在事务外。core 在同一 repeatable-read 快照中读取策略与路由，校验后一次发布；失败保留旧快照，周期核对补发布。整库备份保留值和 UUID，通知清单不含明文，隔离恢复校验全部策略及通知密文；旧库无该表时跳过策略读取。API 与来源/生效状态见 [日常策略设置](../admin-policies.md)。

## 12. 收件箱规则与预演快照（迁移 0019）

`organizer_rules`：UUID/uuidv7 主键，唯一 name，account_id 外键 RESTRICT，source/target/trash 目录 ID 与路径，config_json JSONB（version=2 的文件夹/视频正则管道，含有序步骤与启用状态），auto_trigger_sync 默认 true，created_at/updated_at。源/目标 ID 为非根规范十进制字符串且不同，trash ID/path 同时存在或为空；MOVE_TO_TRASH_DIR 必须配置 trash。读取经 `OrganizerRule::new` 校验，不直接反序列化域实体。账号索引支持根注册查询。

`organizer_runs`：UUID/uuidv7 主键，rule_id 外键 CASCADE，mode/status、64 位小写十六进制 plan_hash、plan_json、stats_json、error_summary、started_at/finished_at；`(rule_id,started_at DESC,id DESC)` 支持最近预演。当前仅写 DRY_RUN/PLANNED，数据库约束 DRY_RUN 必须为 PLANNED；EXECUTE 与后续状态仅保留交接设计的审计取值，离线执行使用下述独立日志。模式/状态事实源为 `OrganizerRunMode/OrganizerRunStatus`。plan_json 保存完整输入快照和规则/根绑定，读取经 `OrganizerPlan::restore` 重新求值并核对同时绑定输入与实际动作的摘要，拒绝篡改/不完整拓扑。命名管道改版摘要标记为 organizer-plan-v2，旧离线规则/计划需重建；样本逐步诊断不入库，不影响摘要。

`LockDomain::Organizer=0x06` 以规则 UUID try-lock 串行预演、修改和删除。规则与同步根变更共用 `SyncRoots=0x05` 的 nil UUID 事务锁：先在事务外读取注册表/网盘祖先链，再在短事务内复读注册表；不一致 409，不在事务中发 HTTP。预演的会话锁不等于开放数据库事务。根隔离、样本 DTO、扫描预算与当前写门禁见[收件箱整理契约](../inbox-organizer.md)。

两表随整库 pg_dump/restore 保存；迁移完成后显式运行现有 migrate 授权流程，runtime_role 的 ALL TABLES 授权覆盖两表，不给运行账号 DDL 权限。没有执行日志的规则删除仍级联删除预演；有执行日志时按下述 RESTRICT 保留依据。当前没有额外整理历史自动清理策略。PostgreSQL 18 集成验收配置 VANE_TEST_DATABASE_URL 执行 ignored 用例；2026-12-06 初版独立临时 PG18 的完整 pg_admin 95 项及管道改版的 4 项整理/会话复核通过，见[验证记录](../inbox-organizer.md)。

## 13. 整理离线执行日志（迁移 0020）

`organizer_executions`：UUID/uuidv7 主键，preview_run_id 唯一且外键 RESTRICT，rule_id 外键 RESTRICT，0020 的 environment 仅允许 OFFLINE；0021 扩展为 OFFLINE/OPEN115，status 来自 OrganizerExecutionStatus，非负 BIGINT revision，64 位小写十六进制 state_hash，JSONB state_json，created_at/updated_at。`(rule_id,created_at DESC,id DESC)` 支持按规则定位；一个预演只有一条执行日志，重启需恢复原日志。

state_json 新建日志保存 version=2，兼容读取 RC8 的 version=1；还包含绑定的预演/规则/plan_hash、选择项、完整 baseline、逐步状态/成功回执/已确认新建 ID/观察 mtime 和固定失败分类，不含凭据、pickcode 或上游报错原文。读取经 ExecutionJournal::restore 重新生成命令并校验所有不变量，再核对行绑定和摘要。checkpoint 校验旧→新为一个合法状态转移，最后 `UPDATE ... WHERE revision=expected RETURNING revision`；每步 IN_FLIGHT、回执、VERIFIED 分别独立提交，HTTP 不在事务内。IN_FLIGHT 的不确定结果不得简单重置；恢复与 429 契约见[执行器说明](../inbox-organizer.md#keep-执行器)。

日志版本决定重建规则：version 1 仅接受原小写 MP4、无字幕命令；version 2 沿用预演快照 video_extensions 识别的视频与已绑定字幕，精确保留原扩展名大小写。单步后继禁止更改日志版本，恢复不会升级旧记录。`verify-restore` 复用同一领域还原逻辑检查两版日志、初始审计及完成交接。此格式扩展不改变迁移 0022 或旧行；RC8 二进制不能读取 version 2，产生新日志后回退须使用匹配的旧备份。具体验证边界见[格式扩展验收](../inbox-organizer-formats.md)。

与 0019 两表一同随 pg_dump/restore 保存，复用 migrate 后 ALL TABLES 授权；不引入自动日志清理。有执行记录的规则 DELETE 返回 409 organizer_execution_retained，数据库 RESTRICT 同时阻止级联丢失。0019–0022 已在 2026-12-07 的 RC3 本机升级中迁移并核对校验和，恢复点及结果见 [RC3 发布记录](../history/releases/release-0.4.0-rc.3.md)。普通构建现有受开关控制的执行路由/工作器，默认关闭；两份指定样本的完整 KEEP 和同步交接验收通过，正式写入仍须另行授权。


## 14. 整理执行控制与逐步审计（迁移 0021）

0019–0021 是整理候选的追加迁移，不修改已执行迁移。0021 保留旧 OFFLINE 数据，只扩展 environment 受控 CHECK，并新增 `cancel_requested BOOLEAN NOT NULL DEFAULT false`。整理子系统沿用 0019/0020 已声明的领域 CHECK；SQL 状态与控制类型均与 core 枚举门禁同步。

`organizer_execution_checkpoints(execution_id UUID REFERENCES organizer_executions ON DELETE RESTRICT, revision BIGINT>=0, status TEXT, state_hash TEXT, detail_json JSONB object, recorded_at TIMESTAMPTZ)` 以 `(execution_id,revision)` 为自然主键。初始快照与每个 CAS 状态推进在同一事务追加审计；后续 detail_json 仅存 step_changes 的 index/previous/next 与 failure，完整当前 baseline 仍在不可变 journal 中。已有 OFFLINE 行回填当前修订，旧历史不虚构。审计分页最多 100 条。

`organizer_execution_controls(id UUID/uuidv7, execution_id UUID REFERENCES organizer_executions ON DELETE RESTRICT, kind TEXT, recorded_at TIMESTAMPTZ)` 记录 CANCEL_REQUESTED / RESUME_REQUESTED。取消用条件 UPDATE 避免重复控制事件；显式恢复持规则和根会话锁清取消标记并记控制事件，禁止自动重启写入或环境提升。两表随整库备份恢复，默认不清理，HTTP 不进入数据库事务。完成后的持久交接见下节，后台派发与退出生命周期已接通；两份指定样本的真实云端验收及精确恢复通过，审计连续保存修订 0–19。

## 15. 完成归档的同步交接（迁移 0022）

`organizer_sync_completions`：execution_id UUID 主键及 organizer_executions RESTRICT 外键、state_hash（64 位小写十六进制）、state_json JSONB object、created_at。保存经构造验证的原规则与 execution ID；读取经 ExecutionCompletion 重新验证原 plan/journal、全部 VERIFIED 与 fingerprint 后核对摘要。与最终 COMPLETED journal CAS 和审计同事务写入，没有中间的丢交接窗口。旧 COMPLETED 不回填。

`organizer_sync_requests`：UUID/uuidv7 主键、execution_id RESTRICT 外键、directory_step 非负整数，二者唯一；status 为 PENDING/ACCEPTED/SKIPPED/NO_MATCH/NEEDS_REVIEW；task_id RESTRICT 外键及 task_root_id/path/relative_path 四字段同时存在或同时为空，binding_hash 认证 request UUID、completion hash、目录步骤及任务绑定；sync_run_id 唯一 RESTRICT 外键，ACCEPTED 必须非空且等于 request.id；NEEDS_REVIEW 可保留原 run ID（仍等于 request.id），其余状态为空；issue_code、retry_after、created_at/updated_at。PENDING/ACCEPTED 必须具备任务绑定。到期索引包含 PENDING/ACCEPTED，仓储每批最多取 32 个；ACCEPTED 仅在关联原运行仍为 RUNNING/PAUSED_COOLDOWN 时进入派发候选。等待时 retry_after 延后 30 秒，终态和 NEEDS_REVIEW 不重派。读取重建 SyncHandoff，不信任裸 JSON 或路径字段。

请求捕获使用同账号唯一最长远端根，停用任务也保留原绑定；无匹配、歧义或关闭自动同步的请求不会因以后改配置自动派发。事务中只读/写 PostgreSQL；根注册变化仍由全局 SyncRoots 会话锁隔离。`LockDomain::OrganizerSync=0x07` 以 request UUID 串行后台交接，按请求→全局 SyncRoots→任务锁顺序受理。首次预约前通过共享 Token/P1 配额完整复核原目录祖先链、归档根与任务根，以及直接子文件的 ID/名称/大小/SHA1/mtime；事实偏差记 NEEDS_REVIEW，停用/忙/冷却/暂时读取失败保留等待。

`sync_runs.requested_target_id TEXT NULL` 为固定 PATH_TRIGGER 请求保存原目录身份；非空时 CHECK 要求 PATH_TRIGGER、非空 scope_path 和规范非根数字 ID。专用 start_path_request 使用预分配 ID，run_seq 增长与初始断点原子提交；普通同步入口保持既有 ID 分配规则。终态清 BFS 断点时保留 scope_path 和 requested_target_id。sync_runs 历史清理排除所有被 request ID 引用的运行（含已预约但未关联的窗口），防止 RESTRICT 导致整批清理失败。同步任务已有捕获请求时删除被 RESTRICT 阻止；§2.9 原级联行为只适用于没有这些新增引用的任务。

两表与新增列随整库备份/恢复保存，不引入交接历史自动清理；runtime_role 复用迁移后的 ALL TABLES 授权。0019–0022 已在本机应用并保留于 RC8 部署，见 [RC8 发布记录](../history/releases/release-0.4.0-rc.8.md)；本轮格式扩展不新增迁移。恢复不得通过删除 request/completion/run 来解除未知状态；固定目录身份改变时停止并人工核对。工作器已接入 App 启动、完成通知及共享退出期限；请求关联前后两个崩溃窗口均恢复原 run ID。已持久预约的请求恢复时复核原绝对祖先路径，并由同步引擎再次校验目录身份；不重新要求文件集合与第一次受理前完全相同，允许正常新条目。普通同步入口不得隐式续跑未终结的固定请求，即使 force 也返回任务忙；启动收敛不得将固定请求作为多余暂停运行丢弃。两份指定样本的真实云端交接验收通过，两个固定原运行均 COMPLETED；真实完成记录另经整库备份、隔离还原与候选 verify-restore 只读校验，九张相关表的完整值保持一致，见[验收记录](../history/acceptance/inbox-organizer-acceptance.md)。

管理台删除被完成交接引用的任务返回 `409 task_sync_handoff_retained`，保留请求及运行审计；未引用的任务沿用原删除行为。

## 2026-12-07：启动收敛的并发夹具修复

`pg_reconcile` 的兄弟测试会对整库执行启动收敛。崩溃夹具从分配 RUNNING 到写好完整检查点期间必须持有任务锁，准备完成后显式释放，才模拟无 owner 的崩溃运行；否则并行收敛可能提前归档尚未写好检查点的运行。一次收敛返回时，跳过的任务可能仍由兄弟收敛持锁处理；终态断言须先在 10 秒内取得对应任务锁，再读取状态，确保该 owner 已提交并释放锁，不能把“本次返回”当成“所有并行收敛完成”。这些约束只影响测试准备和观察，仍并发验证任务锁保护、检查点暂停/保留及无检查点归档，生产收敛与迁移契约保持原样。
