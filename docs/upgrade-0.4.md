# 0.4 开发线升级说明

> 本文安装与升级步骤适用于 0.4 系列。当前开发版使用[独立数据库基线](database.md)，不支持在 0.4 库上原地升级。开发实例的[本地切换记录](validation/current-architecture-migration-2026-12-12.md)仅适用于该次交付。

更新日期：2026-12-07。本文适用于既有部署升级至 `0.4.0-rc.8`；该批次未完成正式 `v0.4.0` 封板。相对 `v0.3.0`，已包含 `0006`–`0022`，另增加独立数据库运行身份及一次性迁移服务。发布范围与验证限制见 [RC8 发布记录](history/releases/release-0.4.0-rc.8.md)。本轮原型重设计的内部兼容要求已解除，见[项目状态](status.md)；本文继续约束既有部署的维护操作。

## 变更与兼容

| 范围 | 行为 |
| --- | --- |
| 连接资源 | 普通查询最多 10 条，后台锁最多 4 条，令牌刷新锁最多 2 条。后台锁容量满时手动运行、任务变更等 try-lock 操作返回 409，可稍后重试；调度及显式删除审批在准入队列等待，不占查询连接。PG 连接预算按每个 core/all 进程最多 16 条，另留运维余量。 |
| resolver 宿主地址 | 根 Compose 的 19798 改为 `VANE_RESOLVER_BIND_ADDR`，默认回环。旧 `VANE_BIND_ADDR` 只影响 8097。远端 Emby/Jellyfin 必须显式设 NAS 私网 IP，且与 `.strm` 的 `VANE_INTERNAL_BASE` 一致。 |
| 同机容器 | 飞牛模板仍用 `http://vane:19798`，不发布 19798；此拓扑无须设置 resolver 宿主地址。不要给容器间访问填写 `127.0.0.1`。 |
| 构建标识 | `vane version`、all/core health/overview 和管理 metrics 显示版本与来源；本地脏树显示 `-dirty`，无来源显示 `unknown`。Docker 显式传完整 SHA，未提交源码应加 `-dirty`。 |
| Sidecar | snapshot/resolve 正文均为 version=2，旧版不兼容。摘流后按 [协议兼容约定](reference/architecture-baseline.md#92-内部协议core-admin-listener)成组替换 core/proxy，核对健康与路由后恢复流量；不通过旧协议重试。 |
| 数据库身份 | Compose 常驻进程改用 vane_runtime；旧初始化身份和密码保留给 migrate/备份。旧 .env 新增独立 VANE_PG_RUNTIME_PASSWORD，先迁移再启动；不能只替换应用而跳过授权。 |
| 浏览器会话 | 管理台登录换取可撤销 Cookie，刷新恢复；最长 12 小时、空闲 2 小时到期，退出/令牌轮换/core 重启后失效。无新表或启动配置，前置反代保留公开 Host 和端口；媒体代理剔除管理凭据，core/proxy 成组升级。CLI Bearer、Webhook 和 Sidecar 凭据沿用独立边界，见 [浏览器会话](browser-sessions.md)。 |

NAS 私网地址示例（替换为实际接口）：

```dotenv
VANE_BIND_ADDR=0.0.0.0
VANE_RESOLVER_BIND_ADDR=192.168.1.10
VANE_INTERNAL_BASE=http://192.168.1.10:19798
```

保持原 `VANE_INTERNAL_BASE` 可避免改写现有 `.strm`；必须换地址时，先确保旧地址仍可访问，并按 `internal_base_aliases` 的已有收养规则迁移。只改新文件的 base 不会自动修复所有历史 `.strm`。共享 resolver 无用户鉴权，不应通过公网反代发布。

## 迁移范围

| 迁移 | 内容 |
| --- | --- |
| 0006 | 运行取消标志、手动预热请求与到期索引 |
| 0007 | 运行进度 JSON |
| 0008 | 受管文件目录分页索引 |
| 0009 | 事件源、事件任务、手动全量范围与 EVENT 模式 |
| 0010 | 事件聚合时间、运行关联与版本确认 |
| 0011 | 任务同步过滤选项；旧任务默认最小视频 10 MiB |
| 0012 | 新入库自动预热意向与队列 |
| 0013 | 事件累计计数表、历史回填与终态运行保留查询索引 |
| 0014 | 事件源/待核对告警冷却、独立观察窗口检测起点与待核对索引 |
| 0015 | 全局应用设置 |
| 0016 | 115 账号真实身份绑定 |
| 0017 | 持久路由配置修订与变更触发器 |
| 0018 | 四组日常策略覆盖的持久修订触发器；通知密文复用全局设置表 |
| 0019 | 收件箱整理规则与不可变预演 |
| 0020 | KEEP 执行日志与逐步回执 |
| 0021 | 持久取消控制、检查点与连续审计 |
| 0022 | 归档完成与固定原运行的同步交接 |

四组日常策略保存后覆盖启动值；恢复静态配置删除该组覆盖，行为与升级后来源/生效状态见 [日常策略设置](admin-policies.md)。

完整 SQL 以 `crates/vane-db/migrations/` 为准。Compose 在一次性 migrate 服务执行迁移与运行授权，常驻运行账号只读核对精确版本/成功标记/校验和。直接部署可显式使用维护身份执行 `vane migrate`；既有高权限启动迁移仍兼容。现有迁移文件不得修改。没有自动降级迁移，旧二进制也不保证识别新状态或额外迁移记录。

## 执行顺序

1. 记录现有镜像、revision、密钥来源和配置；使用**与原部署版本配套**的 `deploy/backup.py create` 生成备份，并用原版本工具/镜像执行隔离 `drill`。`v0.3.0` 不存在事件表，不能直接用当前脚本备份旧库。另存服务配置和媒体目录快照，数据库备份不含媒体文件。
2. 在临时库恢复副本，用对应旧版工具验证密钥可解密，保存升级前镜像和完整备份。`verify-restore` 只校验恢复数据，不执行迁移，也不启动同步。迁移演练须先用候选 `vane migrate` 处理副本库，再用运行身份启动，并置于无外网、无端口发布、无生产媒体挂载的隔离环境；不要把恢复校验通过误认为迁移已验证。
3. 构建候选镜像；Docker 无 `.git`，用 `--build-arg VANE_BUILD_REVISION=<完整SHA或SHA-dirty>` 注入来源。根 Compose 和飞牛模板支持同名构建变量。不要用正式发布版本指代脏工作树镜像。
4. 保留原初始化密码、数据卷与主密钥，在 `.env` 新增独立运行密码；核对 resolver 私网绑定、共享媒体路径和数据库容量。停旧 Vane 后执行 `docker compose run --rm migrate`，成功后 `docker compose up -d vane`。拆分部署须先摘流，成组替换匹配的 core/proxy。完成后检查 `vane version`、`/healthz`、管理总览、一次小目录同步和授权播放，再恢复日常调度。完整 fnOS 命令见 [部署更新](deploy-fnos.md#6-持久化备份与更新)。
5. 升级后用新版本备份工具再次备份并演练，以纳入事件源、事件任务和自动预热数据。真机验收使用 [客户端检查表](client-acceptance.md)。

回滚须停掉会写入的 Vane 进程，在新隔离卷恢复升级前数据库、匹配的主密钥和配置，再切回原镜像。不要让旧二进制直接连接升级后的库，也不要原地删除新表/迁移记录。数据库回滚不会撤销升级后媒体目录上的写入，应依靠对应媒体快照恢复并复核文件管理关系。

## 候选镜像自动验收

`crates/vane-server/tests/backup_drill.rs` 包含四项显式执行的镜像测试，均使用独立 Compose 项目、无外网的内部网络、临时卷和测试凭据，不连接现有部署。指定已构建的镜像和它实际嵌入的完整 revision（脏树镜像保留 `-dirty`）：

```sh
VANE_TEST_BACKUP_IMAGE='替换为本次候选的镜像引用' \
VANE_TEST_BUILD_REVISION='替换为该镜像实际内嵌的完整提交SHA' \
cargo test -p vane-server --test backup_drill --locked --offline -- --ignored --test-threads=1
```

- `candidate_upgrades_legacy_schemas_and_preserves_records_across_restart`：用仓库原始迁移和 SQLx 校验和分别建立 0005、0013、0016、0018 旧结构夹具，写入有效加密凭据与业务记录，再由候选服务启动执行后续迁移（包括 0019–0022）。检查迁移校验和、旧列保留、观察窗口回填、遗留 RUNNING 归档、定向预热意向和累计计数保留；0016 及以后夹具同时检查全局 App ID、115 user_id 和授权会话身份。检查 0017 路由版本在实际路由更新后递增、重启后不重置，并运行 `verify-restore` 解密账号、媒体服务器和事件 Cookie。此项不代表启动过旧版应用，也不代表生产库升级已经完成。
- `three_key_modes_restore_real_records_without_running_jobs`：对候选镜像分别执行文件密钥、环境高熵密钥、口令三种模式的备份/隔离恢复，逐值比对 App ID、四组日常策略（含通知密文）、账号身份及路由版本，并拒绝错误密钥、损坏归档与清单计数不符。夹具按设置键定位 App ID，不依赖新增设置后变化的列表排序；恢复前后仍比较完整设置快照。
- `organizer_recovery_reads_legacy_schema_without_migration_or_dispatch`：在 0018、0019、0020、0021 原结构直接运行只读恢复入口，验证旧 OFFLINE 未知 mkdir、迁移历史及日志保持原值，不迁移或自动派发。
- `organizer_restore_preserves_unknown_writes_audit_and_original_sync_runs`：真实 pg_dump/restore 逐值保留六种非空整理执行、取消控制/逐步审计、受理未关联的固定运行和保留原运行的 NEEDS_REVIEW。恢复校验连续执行两次仍保持全部状态；规则、预演、journal、审计、completion、request、原运行绑定损坏或目录请求缺失均被拒绝，七张整理表的清单计数逐项负向验证。

接续第 8 项的当前原型测试另覆盖 RC8 的 0022 起点和 0033→0034，逐值保存原目标请求、重试关系、旧暂停运行/暂存及 WRITING/MOVING 意向。Compose 运行身份演练在还原后、启动服务前执行 `verify-restore` 和幂等 `prepare-recovery`，确认受限身份启动后保护仍在。结果只记入[本轮验证](validation/redesign-delivery.md)，不追加到历史 RC8 的验收结论。

CI 将构建 SHA 同时传给镜像和测试，防止测试到来源不符的镜像。未设置镜像变量时测试会跳过，不能计作镜像验收通过。实际候选结果与真机边界见 [候选验收记录](history/acceptance/acceptance-0.4-candidate.md)。

预构建镜像与安装包的获取、更新和标签规则见 [镜像部署指南](deploy-images.md)。两个架构各执行真实 Compose 的受限运行身份、数据库容器重建和恢复演练；完整 Rust 升级/三种密钥恢复由发布前 CI 执行。
