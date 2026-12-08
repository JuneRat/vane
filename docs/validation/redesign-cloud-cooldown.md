# 冷却观察与持久化恢复本地验证

范围：接续路线第 5 项的冷却观察子批，起点为 `4480dae`。实际接续状态以[项目状态](../status.md)为准，行为见[cloud 契约](../cloud-access.md#冷却取消与恢复)。本批沿用 0033 schema，没有推送、部署、真实实例切换或真实网盘请求。

## 实现与故障窗口

同步在读取冷却记录前取得逐域观察标记。查询期间的新 429、探针成功或其他状态变化使相应观察失效；开始读取时或应用观察时仍有未确认事件也拒绝对齐，避免读到旧值后清除较新保护。未变化的另一域继续接受观察，缺少数据库行也遵守相同规则。确认后的显式清除转为 half-open，保留 AIMD 和单探针所有权；旧账号快照只能首次初始化，不能重新打开已经完成的事件。

收到实际限流响应时记录固定墙钟期限及独立事件身份；同步、复核、共享 cloud 与 Cookie 事件均在后续 await 前记录。保存成功才确认原事件，取消/失败继续保留，迟到确认不能消费较新事件。后台及退出收尾通过 cloud 的 CooldownSink 重试原期限；存储适配器按域 GREATEST UPSERT，短期限的迟到写入不能覆盖较长期限，刷新冷却、窗口、凭据和 quota_revision 保持独立。显式替换/清除仍是单独存储操作，需先停止相关调用并排空在途写入。

新增 4 项确定性离线用例已通过：旧读取遇到新事件和成功探针、未确认期限及确认前开始的读取、取消/失败后的固定期限重试、旧写入晚于新事件确认。Notify 控制持久化停点，测试不依赖随机并发顺序或放宽超时。存储用例验证并发及迟到期限合并与逐域清除；server 用例以实际外键失败确认没有虚假成功，再插入夹具账号完成重试和新 governor 的恢复。

## 验证

| 检查 | 结果 |
| --- | --- |
| fmt / 完整 Clippy | 最终源码通过 |
| 完整工作区 | 542 项通过、355 项数据库/环境用例默认忽略；11 组 doc-tests 完成 |
| 隔离存储 | 完整 pg_integration 32 项通过，包含新增并发/迟到期限合并用例 |
| 隔离刷新与播放 | pg_server 7 项通过，包含新增真实存储失败、重试和冷却恢复用例 |
| 同步与增量 | sync_pg 59 项、incremental_pg 19 项全部通过，原物化、受管文件保护、取消和同身份恢复保留 |
| Cookie 事件 | event_cases 10 项全部通过 |
| 管理冷却与整理限流 | cooldown 过滤器 5 项、整理限流/确定拒绝 1 项全部通过 |
| 取消与恢复保护 | cancel 过滤器 26 项全部通过，覆盖请求、整理、预热及恢复保护；与其他过滤器有交集，不累加成独立总数 |
| 持久事件批次与可选功能 | 正确模块的完整事件批次 10 项及 organizer-probe Clippy 全部通过；零用例过滤结果不计为通过证据 |

执行时发现持久事件批次过滤器 `event_batches::` 未命中模块，实际模块为 `library_cases::events::`；该零用例结果排除。按正确模块完整执行，最终 10/10 通过、退出码 0。没有删除或缩减原断言。

原始日志保留在本机 `/tmp/vane-redesign58-cooldown-*.log`；完整工作区为 `workspace.log` 后缀，完整 Clippy 为 `clippy-final.log` 后缀，最终事件批次为 `event-batches-fixed.log` 后缀。其他后缀为 `db.log`、`server-pg.log`、`sync-pg.log`、`incremental-pg.log`、`events.log`、`cooldown.log`、`organizer-rate-limit.log`、`organizer-cancel.log` 与 `probe-clippy.log`。日志和隔离配置不提交，本文保存可审阅的实现范围与最终结果。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
# 以下数据库命令均设置 VANE_TEST_DATABASE_URL 为专用容器的 localhost 地址
cargo test -p vane-db --test pg_integration -- --ignored --test-threads=1
cargo test -p vane-server --test pg_server -- --ignored --test-threads=1
cargo test -p vane-sync --test sync_pg -- --ignored --test-threads=1
cargo test -p vane-sync --test incremental_pg -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin event_cases:: -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin library_cases::events:: -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin cooldown -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin offline_organizer_rate_limit -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin cancel -- --ignored --test-threads=1
cargo clippy -p vane-server --all-targets --features organizer-probe -- -D warnings
```

本轮继续使用专用 PostgreSQL 18 Alpine 容器 `vane-redesign58-01a25647`，localhost 端口核实为 32769；只使用本轮夹具。Cargo 使用 CARGO_INCREMENTAL=0、CARGO_BUILD_JOBS=2，数据库 test-threads=1；用例内部并发保留。外部 HTTP 使用离线 Mock。第一次局部编译发现 time 类型没有 OffsetDateTime::MIN，已改为按已有可选期限取最大值；该失败不计为通过证据。

## 边界

未确认期限保存在当前进程内，没有新增磁盘冷却日志。正常退出尝试保存；强制退出或存储持续不可用时，新进程只从最后已提交期限恢复。本子批不宣称未提交事件已经成为备份事实，也不提供在线人工清除与在途事件之间的数据库栅栏。

未知整理写入、恢复后的未决本地意向和凭据恢复日志继续保护；430004 与成功空 data 继续 Unknown，自动 unlink 关闭。第 5 项仍需账号实体/凭据端口归属子批，第 6–8 项、完整 R3、Missing、消失目录及容量/NAS/长稳尚未完成。
