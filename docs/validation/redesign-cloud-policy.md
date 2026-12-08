# 账号配额持久版本本地验证

范围：接续路线第 5 项的限额版本子批，起点为 `1df4281`。契约见[共享 cloud](../cloud-access.md#冷却取消与恢复)，实际接续状态以[项目状态](../status.md)为准。没有推送、部署、真实实例切换或真实网盘请求。

## 实现与数据映射

迁移 `0033_account_quota_revision.sql` 只增加 accounts 的正整数 quota_revision 和递增触发器。旧账号映射为 1，quota_config 实际变化与版本递增同事务提交；非配额写入、相同配置和失败事务不消耗版本。cloud、同步、复核、事件、预热和管理员发布使用同一受检 PolicyRevision，拒绝旧快照、乱序发布及无版本安装覆盖已接受的版本。已消费额度、GCRA 债务、播放活跃标记及冷却保留。

本轮专用 PostgreSQL 18 Alpine 容器仍为 `vane-redesign58-01a25647`，仅绑定 localhost。迁移前确认版本 0032，保存 custom-format 备份与逐行哈希；原有 216 个 accounts、216 个 account_quota_states 在容器恢复后全部保持不变。迁移到 0033 后，对原 ID 集合再次比较：432 个原记录没有改变或丢失，216 个原账号均映射为版本 1。比较 accounts 时只排除新增 quota_revision，包含原配额 JSON、密文、Token 版本、状态和时间等全部原字段；冷却记录比较完整行。新测试夹具不混入原记录集合。

临时映射报告为 `/tmp/vane-redesign58-policy-mapping.json`，原 0032 备份为 `/tmp/vane-redesign58-prequota-0032.dump`。它们只包含本轮隔离夹具，不是实际实例备份；不提交临时文件。真实切换及备份还原交付仍属后续第 8 项。

## 验证

| 检查 | 结果 |
| --- | --- |
| fmt / 完整 Clippy | 通过，未跳过门禁 |
| 完整工作区 | 538 项通过、353 项数据库/环境用例默认忽略；11 组 doc-tests 完成 |
| 隔离版本事务 | 1 项通过：相同配置/非配额写入不递增、回滚保留原版本、行锁串行提交为 2/3、乱序发布保留最终限额、密文与 Token 版本保留 |
| 0032 → 0033 映射 | 216 个账号和 216 个冷却记录逐行保留，原账号版本均为 1 |
| 隔离存储与刷新/播放 | 完整 pg_integration 31 项、pg_server 6 项全部通过；包括旧迁移升级、凭据并发刷新与加密日志恢复、实际 HTTP 播放授权回归 |
| 管理、同步及可选功能 | 管理员 PATCH 1 项、sync_pg 59 项、可选 organizer-probe Clippy 通过 |

新增离线用例验证版本 0/超出存储范围被拒绝、旧版本与同版本冲突无法放宽限额、分钟窗口仍阻断已经消费额度的请求，以及真实 cloud 服务使用旧账号快照仍保留管理员已发布的较新策略。数据库用例在短事务中做回滚和并发写入；没有事务内上游 HTTP。

完整存储回归最初为 29 项通过、2 项失败：两个早期迁移夹具仍使用当前账号插入接口，因旧表缺少 quota_revision 而失败。已改为按原 accounts 列建立经过领域构造和加密的旧账号，升级断言全部保留；当前生产仓储继续要求完整迁移后的 schema，没有加入旧 schema 回退。修正后的完整 Clippy、工作区、存储与刷新/播放检查顺序执行并以退出码 0 完成，存储最终 31/31 通过。此前失败不计为通过证据。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
# VANE_TEST_DATABASE_URL 指向专用隔离容器的当前 localhost 端口
cargo test -p vane-db --test pg_integration account_quota_revision -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin account_quota_revision -- --ignored --test-threads=1
cargo test -p vane-db --test pg_integration -- --ignored --test-threads=1
cargo test -p vane-server --test pg_server -- --ignored --test-threads=1
cargo test -p vane-sync --test sync_pg -- --ignored --test-threads=1
cargo clippy -p vane-server --all-targets --features organizer-probe -- -D warnings
```

最终原始日志保留在本机 `/tmp/vane-redesign58-policy-clippy-fixed.log`、`/tmp/vane-redesign58-policy-workspace-fixed.log`、`/tmp/vane-redesign58-policy-db-final.log` 与 `/tmp/vane-redesign58-policy-server-pg.log`；专项日志为 `/tmp/vane-redesign58-policy-admin-pg.log`、`/tmp/vane-redesign58-policy-sync-pg.log` 与 `/tmp/vane-redesign58-policy-probe-clippy.log`。临时日志不提交，本文保存可审阅的范围、命令、结果与数据映射。

本轮 Cargo 使用 CARGO_BUILD_JOBS=2，数据库用例使用 test-threads=1；用例内部并发保留。编译曾因本地磁盘耗尽而中断，只清理了可重建的 target/debug/incremental 缓存，随后工作区完整重验通过。后续构建使用 CARGO_INCREMENTAL=0，不更改测试行为、超时或断言。专用容器也曾停止；恢复后验证全部原夹具哈希，再按实际新端口 32769 重跑数据库验证。此前端口为 32943，失败连接和中断编译不计为通过证据。

## 边界

本子批不自动识别运行中的手工数据库回拨；旧备份恢复仍须停进程、按[恢复保护](../recovery-admission.md)准备，再启动读取恢复的版本。配额版本不替代凭据版本、请求身份或业务恢复资格。冷却观察与新内存事件的并发窗口仍需独立子批处理，第 5 项尚未整体完成；第 6–8 项仍在同一持续 goal 内。

430004 与成功空 data 继续 Unknown，自动 unlink 关闭。未知整理写入、恢复后的未决本地意向和无法核验的凭据日志仍保持保护，不自动重放或标记成功。完整 R3、Missing、消失目录、容量/NAS/长稳未验收。
