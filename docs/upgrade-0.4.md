# 0.4 开发线升级说明

日期：2026-12-04。当前版本 `0.4.0-dev`，尚未建立正式发布 tag。相对 `v0.3.0`，开发线已包含 `0006`–`0014`；最新一轮为 [115 事件告警与指标](operations-p0.md)，追加迁移 0014。

## 变更与兼容

| 范围 | 行为 |
| --- | --- |
| 连接资源 | 普通查询最多 10 条，后台锁最多 4 条，令牌刷新锁最多 2 条。后台锁容量满时手动运行、任务变更等 try-lock 操作返回 409，可稍后重试；调度及显式删除审批在准入队列等待，不占查询连接。PG 连接预算按每个 core/all 进程最多 16 条，另留运维余量。 |
| resolver 宿主地址 | 根 Compose 的 19798 改为 `VANE_RESOLVER_BIND_ADDR`，默认回环。旧 `VANE_BIND_ADDR` 只影响 8097。远端 Emby/Jellyfin 必须显式设 NAS 私网 IP，且与 `.strm` 的 `VANE_INTERNAL_BASE` 一致。 |
| 同机容器 | 飞牛模板仍用 `http://vane:19798`，不发布 19798；此拓扑无须设置 resolver 宿主地址。不要给容器间访问填写 `127.0.0.1`。 |
| 构建标识 | `vane version`、all/core health/overview 和管理 metrics 显示版本与来源；本地脏树显示 `-dirty`，无来源显示 `unknown`。Docker 显式传完整 SHA，未提交源码应加 `-dirty`。 |
| Sidecar | 新快照含播放分流与改写策略字段。先升级所有 proxy，再升级 core；旧 proxy 会拒绝新增字段。回滚时先恢复 core，再恢复 proxy。 |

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

完整 SQL 以 `crates/vane-db/migrations/` 为准。迁移随服务启动自动执行，现有迁移文件不得修改。没有自动降级迁移，旧二进制也不保证识别新状态或额外迁移记录。

## 执行顺序

1. 记录现有镜像、revision、密钥来源和配置；使用**与原部署版本配套**的 `deploy/backup.py create` 生成备份，并用原版本工具/镜像执行隔离 `drill`。`v0.3.0` 不存在事件表，不能直接用当前脚本备份旧库。另存服务配置和媒体目录快照，数据库备份不含媒体文件。
2. 在临时库恢复副本，用对应旧版工具验证密钥可解密，保存升级前镜像和完整备份。`verify-restore` 只校验恢复数据，不执行迁移，也不启动同步。迁移演练须另用候选服务启动副本库，并置于无外网、无端口发布、无生产媒体挂载的隔离环境；不要把恢复校验通过误认为迁移已验证。
3. 构建候选镜像；Docker 无 `.git`，用 `--build-arg VANE_BUILD_REVISION=<完整SHA或SHA-dirty>` 注入来源。根 Compose 和飞牛模板支持同名构建变量。不要用正式发布版本指代脏工作树镜像。
4. 核对 resolver 私网绑定、共享媒体路径和数据库容量；按 proxy → core 顺序替换。服务启动完成后检查 `vane version`、`/healthz`、管理总览、一次小目录同步和授权播放，再恢复日常调度。
5. 升级后用新版本备份工具再次备份并演练，以纳入事件源、事件任务和自动预热数据。真机验收使用 [客户端检查表](client-acceptance.md)。

回滚须停掉会写入的 Vane 进程，在新隔离卷恢复升级前数据库、匹配的主密钥和配置，再切回原镜像。不要让旧二进制直接连接升级后的库，也不要原地删除新表/迁移记录。数据库回滚不会撤销升级后媒体目录上的写入，应依靠对应媒体快照恢复并复核文件管理关系。

## 候选镜像自动验收

`crates/vane-server/tests/backup_drill.rs` 包含两项显式执行的镜像测试，均使用独立 Compose 项目、无外网的内部网络、临时卷和测试凭据，不连接现有部署。指定已构建的镜像和它实际嵌入的完整 revision：

```sh
VANE_TEST_BACKUP_IMAGE=vane:candidate-43a622f-amd64 \
VANE_TEST_BUILD_REVISION=43a622f188e0e46c4474d25cead85d5806986ac1 \
cargo test -p vane-server --test backup_drill --locked --offline -- --ignored --test-threads=1
```

- `candidate_upgrades_legacy_schemas_and_preserves_records_across_restart`：用仓库原始迁移和 SQLx 校验和分别建立 0005、0013 旧结构夹具，写入有效加密凭据与业务记录，再由候选服务启动执行后续迁移。检查迁移校验和、旧列保留、观察窗口回填、遗留 RUNNING 归档、定向预热意向和累计计数保留；重启服务后再次检查，并运行 `verify-restore` 解密账号、媒体服务器和事件 Cookie。此项不代表启动过旧版应用，也不代表生产库升级已经完成。
- `three_key_modes_restore_real_records_without_running_jobs`：对候选镜像分别执行文件密钥、环境高熵密钥、口令三种模式的备份/隔离恢复，并拒绝错误密钥、损坏归档与清单计数不符。

CI 将构建 SHA 同时传给镜像和测试，防止测试到来源不符的镜像。未设置镜像变量时测试会跳过，不能计作镜像验收通过。实际候选结果与真机边界见 [候选验收记录](acceptance-0.4-candidate.md)。
