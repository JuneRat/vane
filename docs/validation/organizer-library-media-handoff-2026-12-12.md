# 整理、入库与双媒体刷新交接验证

日期：2026-12-12。关联契约：[整理完成交接](../library-requests.md#整理完成交接r2)、[收件箱整理](../inbox-organizer.md)、[持久媒体刷新](../media-integration.md#入库完成后的持久刷新)。当前进度见[项目状态](../status.md)。

## 范围与实现

用户已确认播放及自动新增/更新实测通过，本批接续正常的整理完成 → 持久入库请求 → STRM → Emby/Jellyfin 刷新，不重复上述客户端实测。

本批只增加 PostgreSQL 集成回归，没有修改生产业务代码、接口、配置或表结构。新增用例 `verified_organizer_handoff_survives_two_restarts_and_refreshes_both_instances_once` 使用真实 Vane 组合根、专用 PostgreSQL 18、本机 Open115 写协议 Mock 和两台媒体服务 Mock；默认标记 `#[ignore]`，须显式提供隔离数据库并执行。两个 App 重启阶段均由正常后台 worker 发现和处理持久工作。

## 贯通断言

| 阶段 | 核验内容 |
| --- | --- |
| 整理执行 | 通过管理执行 API 完成 KEEP 整理，真实共享 cloud/HTTP 适配器向协议 Mock 发起 6 次写请求，效果核验后进入 COMPLETED |
| 原子交接 | 生成 2 条 organizer 来源入库请求，保留原目录与请求身份；尚未分配运行。重复终态 checkpoint 被拒绝，交接请求不增加，完整完成后原任务占用解除 |
| 第一次重启 | 销毁原 App 后重新 bootstrap，正常 library worker 完成两条原请求；请求与固定运行使用同一 UUID。重复 dispatch 不增加运行，最终恰有 2 个 COMPLETED 运行和 2 份非空 STRM |
| 持久刷新 | 自动预热没有记录；暂停媒体 worker 时，两实例各有一条未发送、未结算的刷新意向，使用同一最新入库代次 |
| 第二次重启 | 仅提前隔离库的刷新期限后销毁并重新 bootstrap，正常媒体 worker 按 Emby/Jellyfin 各自协议发送刷新；各实例恰有一次 POST，均 accepted 并结算 |
| 去重与文件保护 | 两次重启后原整理修订、请求和运行身份保持，远端写请求仍为 6 次；STRM 字节保持，非受管 `manual-note.txt` 保持，Missing 记录为 0 |

配套已有回归覆盖完成事务失败回滚、持久占用对原任务及后来新增任务的保护、忙碌等待与重启恢复、双领取去重、不完整归档拒绝、取消/未知结果不交接，以及逐实例刷新退避、绑定变化、代次栅栏和未知发送保护。新用例补充这些域之间的正常贯通，不扩大远端写入或恢复资格。

## 检查结果

最终源码的完整门禁和 26 项隔离数据库回归均通过：

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | 通过 |
| `cargo test --workspace --locked --offline` | 711 项通过，467 项环境测试默认忽略；11 组 doc-tests 完成 |
| organizer worker 交接专项 | `organizer_execution_cases::sync_dispatch::`，排除 `disposition_cases::`，实际 12 项通过，无忽略 |
| 整理完成事务专项 | `organizer_sync_handoff_`，实际 3 项通过，无忽略 |
| 持久媒体刷新与状态专项 | `media_cases::refresh_cases::`，实际 11 项通过，无忽略 |

源码父提交为 `5f69db7653f392ec9e62af33cda03fb009e24ac2`，最终 Rust/Cargo 输入 SHA256 为 `ef13b1b3e890a5034540a8682007afa9e8a0e40bb18a9e3482f3ce24cb92b087`。各项检查均对应这一最终输入，脚本退出 0；不复用夹具修正前的检查结果。

三个专项均执行 `cargo test -p vane-server --test pg_admin --locked --offline <FILTER> -- --ignored --test-threads=1 --nocapture`；交接专项另加 `--skip disposition_cases::`。专项之间没有用例交集，实际共 26 项通过；工作区默认忽略的新用例不算作已执行，以上显式专项结果才是其通过证据。

专项使用随机绑定到 `127.0.0.1` 的临时 PostgreSQL 容器，各用例创建独立数据库；脚本在 finally 清理本批容器与匿名卷。不连接真实 Vane 数据库，不把缺环境或零项筛选计为通过。

准备过程中，新测试首先因媒体实例缺少必填播放路由而失败；补齐后，Emby Mock 使用了无 `/emby` 前缀的 Jellyfin 地址，刷新被明确拒绝。两次失败均修正测试夹具后重新验证，没有改变生产错误处理或降低断言。本地保护脚本首次比较因保存的 JSON 列表与内存挂载元组表示不同而失败；统一 JSON 表示后完整字段和媒体哈希比较通过，没有删除比较字段或修改运行配置。

日志和检查结果保存在 gitignored 私密目录 `target/organizer-handoff-20261212/`；本地保护基线及只读结果在 `target/organizer-handoff-local-20261212/`。不提交凭据、配置、上游错误体或签名地址。

## 真实实例边界

北京时间 2026-12-12 的只读前后核验确认本地 Vane 健康，原 Vane/PostgreSQL/Jellyfin 容器身份、环境、挂载、网络、端口、账号、任务、两台媒体实例与绑定、媒体记录 ID、迁移校验和及全部媒体 SHA256 保持。`held=false`，schema 0040。

原实例仍运行固定源码 `f5b047a3182470e13ad829e24e1382cab4edbbf1` 的镜像 `vane:rotation-review-f5b047a31824`，image ID 为 `sha256:a24a852cd103263b4c949438da1d26e68ef8b418a28fda137954a99a7a5b0a55`。本批没有生产代码变更，不构建或替换镜像。

本地整理规则为 0，尚无整理执行或 organizer 来源入库请求，`VANE_ORGANIZER_WRITE_ENABLED=false`；没有为真实账号创建规则或开启写入。NAS Emby 保留，自动 unlink 继续关闭。隔离贯通验证不代表真实 115 整理已启用，也不替代真实远端样本、媒体发现或客户端体验验收；后续真实整理须使用明确范围的专用样本与操作授权。Missing 权限对照、性能/NAS 和长稳继续按原优先级后置。
