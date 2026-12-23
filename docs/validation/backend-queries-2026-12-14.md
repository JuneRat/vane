# 并发测试隔离、任务摘要查询与播放短窗口复核

2026-12-14，Vane 0.5.0-dev，改动前源码 `4b32225`。本轮实测控制台 SQL 和四代理播放窗口，并复算 12 月 12 日保留的请求样本。未切换部署，未使用真实网盘、媒体库或用户数据。

## 并发测试隔离

格式、Clippy 和默认工作区测试通过（736 项）。前端类型检查、lint、构建和 67 项测试通过。修正[真实后端浏览器测试](../../web/tests/real-backend.e2e.mjs)后，测试先展开网盘文件技术详情，再核对大整数文件 ID，重新运行通过。限定角色、备份与恢复另在专用环境通过。

在临时 PostgreSQL 18 上运行 `cargo test --workspace --no-fail-fast -- --ignored --test-threads=4`，466 项通过，5 项失败。对失败项单线程复跑全部通过，四线程复跑仍有两项停止任务测试失败。整理字幕刷新、首次接管账号绑定和 webhook 水位三项未再复现，原因待查。

用同一份 pg_admin 测试二进制启动两个并行进程，分别传入 `--ignored controls::stop_running_listing` 和 `--ignored controls::stop_during_materialization`。每轮创建空库，两个进程通过 VANE_TEST_DATABASE_URL 指向同库或同一 PostgreSQL 实例中的各自独立库。交替执行三轮。

| 连接方式 | 列目录时停止 | 物化时停止 |
| --- | --- | --- |
| 共用数据库 | 0/3 通过 | 0/3 通过 |
| 各用独立数据库 | 3/3 通过 | 3/3 通过 |

同库三轮的两条首次同步均为 ABORTED_ERROR。[物化测试](../../crates/vane-server/tests/pg_admin/controls.rs)在首次同步后只[等待终态并释放锁](../../crates/vane-server/tests/pg_admin.rs)，没有确认成功和旧文件存在。后续旧文件缺失无法证明取消操作删除了文件。

各测试有独立的模拟驱动和数据目录，但[调度器](../../crates/vane-server/src/library.rs)从[库级队列](../../crates/vane-db/src/repos/library_requests.rs)取到期请求，其他实例也有机会领取。对照支持共享数据库导致测试互相干扰，尚未记录每条请求由哪个实例领取。本次将 pg_admin 和 pg_webhook 的应用测试迁到统一的临时库夹具，同一用例内的并发参与者继续共用该库。第二次触发前验证首次运行成功和文件存在。模拟服务由夹具持有至用例结束，避免后台请求访问已被回收的服务。

修复后使用相同的四线程命令，测试框架报告 471 项通过、0 失败。需单独设置镜像等环境变量的恢复演练结果沿用本轮改动前专项。格式、Clippy、736 项默认测试及 6 项容量夹具测试均通过。

## 任务摘要的扫描成本

[任务列表](../../crates/vane-server/src/admin/tasks.rs)的 `tasks_list` 通过 [task_summaries](../../crates/vane-db/src/repos/console.rs) 读取摘要。改动前 SQL 对所有文件按任务分组，组内统计冲突，同时用分组是否存在判断任务是否有文件。因此即使没有冲突，查询成本仍随所有文件数增长。首页轮询任务列表也会触发这条查询。

在一次性 Docker 容器中加载 [2026121201 基线](https://github.com/JuneRat/vane/blob/bfa7a91efc91809ad3e7e0a952bc35a7148d2610/crates/vane-db/migrations/2026121201_current.sql)，PostgreSQL 18.7，Linux arm64。每个有文件的任务生成等量记录，序号为 1000 倍数时设为 CONFLICT_CREATE，其余为 ACTIVE。每批导入后对文件表执行 VACUUM ANALYZE 并分析任务表。取任务参数为 NULL 的完整 SQL，用双向 EXCEPT ALL 比对后，交替改变先后顺序，各测六次 EXPLAIN (ANALYZE, BUFFERS, TIMING OFF)。表中为数据库执行时间中位数，单位毫秒。

| 数据分布 | 文件数 | 改动前 | 候选 | 差异行 |
| --- | ---: | ---: | ---: | ---: |
| 10 个任务交错写入 | 10,000 | 4.10 | 0.84 | 0 |
| 10 个任务交错写入 | 300,000 | 40.91 | 0.77 | 0 |
| 10 个任务按任务聚集，另有 10 个空任务 | 10,000 | 2.39 | 0.64 | 0 |
| 同上 | 300,000 | 34.98 | 0.70 | 0 |

两种候选都先用 WHERE 将冲突限定为 CONFLICT_CREATE 和 CONFLICT_MOVE，再按任务计数，保留运行记录和待审批记录的原有判断。交错组用 EXISTS 判断文件存在，计划选择了顺序扫描，空任务或数据聚集时可能扫完全表。第二组改用以下表达式替代原来的 `f.task_id IS NOT NULL`，可用已有的 `media_files_task_catalog_idx`。

```sql
(SELECT m.id FROM media_files m WHERE m.task_id = t.id ORDER BY m.id LIMIT 1) IS NOT NULL
```

30 万行第二组中，原计划三个执行进程各扫描 10 万条索引记录。候选从任务状态索引返回 300 条冲突，并按任务查首条文件。原始六次耗时为 35.825、32.472、32.289、34.687、38.276、35.270，候选为 0.813、0.776、0.551、0.440、0.824、0.627。

实验与其他构建或测试共享主机。只比较同组内结果。本次采用第二组方案，集成测试覆盖空任务、普通文件、两种冲突和单任务及全量参数。还需测量预备语句通用计划、频繁更新下的可见性、仅有运行或待审批记录的任务，以及高冲突比例。

## 整理历史的查询放大

[execution_list 与 execution_view](../../crates/vane-server/src/admin/organizer.rs) 改动前先列最近 50 个 ID，再串行读取每条[执行记录和原计划](../../crates/vane-db/src/repos/organizer_executions.rs)、规则及[处置](../../crates/vane-db/src/repos/organizer_dispositions.rs)。已有处置时再次读取执行和计划，并校验检查点。成功路径按源码计为 1 + 4N + 3D 次 SQL，N 为取回的执行数，D 为有处置的记录数。50 条对应 201 至 351 次。未实测该接口耗时。

列表页面只展示状态和执行编号，但现有 API 约定包含完整日志和处置。本次保留响应字段，改由仓储一次读取最近 50 条执行及关联的预演、处置和检查点，非空列表另查一次规则。复用单条读取的领域还原和哈希校验。查询往返次数与条数无关，日志还原、哈希和序列化仍随记录大小增长。

## 12 月 14 日离线复测

macOS arm64，release 构建，`4b32225` 加本次未提交改动。运行 `python3 deploy/tests/capacity.py --full-window --report target/check14-window.json`，独立 PostgreSQL 18 Alpine 容器，四个代理、五个会话、两个任务，10 万视频、20 万附属文件和 1 万目录。后台阶段 270.05 秒，功能检查通过。保留[请求样本、监测分段及原始文件摘要](evidence/capacity-window-2026-12-14.json)。

| 窗口 | 每组请求 | 对照 p95 | 后台 p95 | 结论 |
| --- | ---: | ---: | ---: | --- |
| 前 30 轮 | 150 | 380.49 ms | 365.18 ms | 通过 |
| 全程 | 681 | 379.72 ms | 362.57 ms | 通过 |

短窗后台样本取自全程，合计 1,512 次请求均为有效 302。后台组客户端最大启动延迟 3.35 ms。监测循环中策略请求、RSS 采集和运行记录请求最大耗时分别为 12.89、22.79、8.10 ms。两处优化查询均不在该循环中。此次未复现旧短窗异常，不能将变化归功于查询优化。主任务列举预置，未验证自动调度竞争、真实网盘或 NAS 长稳。

## 12 月 12 日播放延迟复核

[原始证据](evidence/capacity-throughput-2026-12-12.json)中，取 full_scale.report 的 short_baseline_requests 与 playback_requests 前 30 轮，各 150 次。按[夹具](../../crates/vane-server/tests/capacity/measure/full_window.rs)的 elapsed_ms 排序取第 143 项，p95 从 509.09 升至 659.62 毫秒，上限 610.91 毫秒。保留全部样本及原失败结论。

两组分别有 6 次和 8 次超过该上限。两组各有 6 次冷启动或重新解析超限，差异集中在第 11 轮的两次 seek，耗时 1493.61 和 1198.15 毫秒。按 scheduled_ms 减 elapsed_ms 估算，这两次启动分别晚约 38 和 28 毫秒，另一个会话晚约 832 毫秒才开始。后一个延迟不能直接解释前两个请求的耗时。

[监测循环](../../crates/vane-server/tests/capacity/measure.rs)依次请求策略、采集 RSS、请求运行记录再休眠。相邻采样间隔 2.47 秒包含整个循环及调度等待，无法归因到单条 SQL。该循环也没有调用任务摘要和整理历史。下一次应分开测量客户端唤醒、代理接收、连接池等待、数据库执行、取链及返回时间，保留原有阈值和短窗、全窗对照。详见[容量基线](capacity-baseline.md)。
