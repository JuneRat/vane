# 0.4 加固验证（2026-12-04）

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

本记录对应 `0.4.0-dev` 工作树，不代表正式版本封板。本轮不使用生产数据库、真实网盘凭据或用户媒体目录。

## 回归范围

- 获取 advisory lock 期间取消、服务端 statement timeout、显式释放及独立连接重新加锁。
- 后台四个锁用满后查询与两个刷新锁仍可用；等待取消回收准入，管理健康检查正常，手动运行容量满返回 409 且不创建记录。
- WRITING/MOVING 崩溃恢复，以及过滤期间冻结意向、重新纳入后收敛。
- 索引匹配对照旧线性算法：play key 优先、歧义后指纹回退、大小匹配、复制未消失、部分扫描不收养。
- 升级构建版本与 revision、默认 resolver 发布边界。

## 执行结果

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- Rust 默认测试：311 通过，150 忽略（含数据库、镜像恢复与手动基准）；无数据库跳过不算数据库验证。
- 前端 typecheck/lint/build 通过，38 项浏览器测试通过，产物与已提交 dist 一致。
- Python 部署测试：19 通过，包含默认回环发布、显式私网绑定和飞牛内部解析端口不发布。
- 80 项本地 Markdown 链接/锚点核对通过。
- 隔离 PostgreSQL 18：148 项通过，0 失败。显式设置一次性 `VANE_TEST_DATABASE_URL`，执行 `cargo test --workspace --locked --offline -- --ignored --skip three_key_modes_restore_real_records_without_running_jobs --skip matching_index_synthetic_measurement --test-threads=1`。
- 最终 Docker 镜像构建通过；对该镜像单独执行 `three_key_modes_restore_real_records_without_running_jobs`，文件密钥、高熵环境密钥、口令 + salt 三种模式均通过。恢复流程校验真实测试记录，不启动同步任务。
- 手动匹配基准 1 项通过。以上合计 461 项 Rust 测试（311 默认 + 148 数据库 + 1 恢复 + 1 基准），没有把缺环境变量的跳过算作通过。
- 镜像为本机 `linux/arm64` 构建，标签 `vane:hardening-test`，镜像 ID `sha256:d9db898789b97edfa3fdd7aea2f5d578abbdb7a4d42c073f96a5ccf1b37461f8`。镜像与本地二进制均报告 `vane 0.4.0-dev (5c8a79bfa4b2a6c0f2949f521a39b66507fb584f-dirty)`；SHA 是工作树基线，`-dirty` 明确表示包含未提交修改。

原先失败的 `crash_leftover_intents_converge_by_fingerprint` 和 `writing_orphan_without_a_parent_directory_converges_to_deleted` 已通过。新增的过滤冻结/重新纳入恢复、等待加锁被取消、SQL 超时、后台满载下健康检查与刷新均通过。没有修改已发布迁移或添加新迁移。

## 性能验证边界

`cargo test -p vane-sync --lib matching_index_synthetic_measurement -- --ignored --nocapture` 使用 1 万/10 万条内存记录测量构建索引、全部 ID 查询和分布均匀的 1,000 次旧线性查询。该基准不含网盘、SQL 或文件系统，不能推导整个 NAS 同步耗时。FULL、staging 和路径集合仍有线性内存占用。

2026-12-04 本机 macOS arm64、Rust 1.98.1 **debug** 构建，在并行镜像构建期间得到以下单次结果；不是正式性能 SLA。索引查询列为全部 N 项，旧线性查询列仅为 1,000 项，因此不直接计算倍数。

| 内存记录数 | 建立 ID 索引 | 查询全部 ID | 旧线性查询 1,000 个 ID |
| --- | --- | --- | --- |
| 10,000 | 36.14 ms | 10.83 ms | 311.12 ms |
| 100,000 | 151.20 ms | 98.76 ms | 4,864.73 ms |

基准数据全部已 staged，因此此表只测 ID 索引路径；play key / 指纹的歧义与复制语义由对照测试验证。需要目标 NAS 的吞吐/内存结论时，另用 release 构建、实际目录规模和离线 Mock 进行完整同步测量。

## 尚未覆盖

真实客户端按 [检查表](../../validation/client-acceptance.md) 继续验收，未把合成 UA 或容器测试记作真机通过。本轮未在 Intel NAS 真机上运行，也未进行目标 NAS 的端到端大库性能验收。
