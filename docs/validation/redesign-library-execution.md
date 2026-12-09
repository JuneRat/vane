# Library 固定请求执行与恢复验证

日期：2026-12-09。基线 `d186a20`，仅本地原型、离线 Mock 和专用隔离 PostgreSQL；不切换真实实例。无新增迁移，沿用 0001–0033。

## 覆盖

library 统一策略与固定运行资格、请求完成判定和预约后复核。测试覆盖准入后取消/授权撤销、绑定/启用变化、关联与读取失败、running 持久化失败、停机退回预约、释放前禁止取消结算、固定检查点损坏不分配替代运行、事件成员/代次和未完成物化证据。

## 验证结果

fmt、完整 Clippy 与默认工作区 592 项通过、371 项默认忽略，11 组 doc-tests 完成。隔离同步 66 项、请求 45 项、受管文件 2 项、预热 18 项、恢复保护 7 项、增量 19 项及整理交接 3 项全部通过；各过滤组交集不重复累计。前端类型、本地文档链接/锚点和差异检查通过。 精确契约见[固定运行](../library-requests.md#固定运行准入完成与恢复资格)。


隔离容器为本轮专用 `vane-redesign58-01a25647`（PostgreSQL 18，回环端口 32769），管理/同步主库分别为 `vane_library_execution_admin_01a2591b` 和 `vane_library_execution_sync_01a2591b`；管理事件夹具另建临时库并在结束时清理。两个主库均实际执行 33 个迁移，不使用真实数据库。

命令为 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`，以及 sync 的 `sync_pg/incremental_pg` 和 server 的 `pg_admin` 对应过滤器，数据库用例显式加 `-- --ignored --test-threads=1`；零用例过滤视为失败。结果汇总为本机 `/tmp/vane-library-execution-final-results.json`，日志与汇总同前缀；本页保存可长期核对的结论与范围。

新增真实库断言：任务预约在持有时阻止取消结算，显式 release 后立即可重新获取锁、容量归零且请求结算取消；损坏原目标检查点使原请求待复核，没有第二个运行，取消后仍可安全结束。端口单测覆盖关联/读取/保存失败、停机、撤权和配置变化时的释放顺序。初轮仅因未使用 import、预约类型路径与测试导入产生编译错误，修正后完整重跑；失败编译不计入上列通过数。
