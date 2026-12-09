# library 实体与入库规则本地验证

日期：2026-12-09。范围：接续第 6 项的实体与规则子批，起点 `5b863e2`。实际进度见[项目状态](../status.md)，行为见[入库实体契约](../library-requests.md#入库实体与规则归属)。没有新增迁移或真实实例切换。

## 实现与故障窗口

library 拥有受检任务、受管文件、双预算、文件类型/状态、同步选项、分类和命名；数据库还原、media 预热/所有权、sync 与 server 管理预览直接使用同一实现。新增 media → library 单向依赖，门禁同步更新。状态字符串与存储格式保持原值。`LibraryInvariantError` 被 db/sync 类型化包装，物化按致命错误处理领域损坏。

原实体、状态表、过滤与命名测试迁到领域。新增数据库还原测试覆盖非法预算/策略、退役启用冲突、MOVING 原 ID/版本/目标/保护标志保留，以及缺少移动目标、ACTIVE 残留目标和越界路径拒绝。首次 Clippy 找到迁入文件的未使用 import，随后编译发现管理预算适配器仍返回 CoreError；已删除无用 import 并将适配器改为 library 类型化错误，没有放宽 lint 或增加 core 反向依赖。初始失败日志不计为通过。

## 验证结果

| 检查 | 最终结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 退出 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 退出 0 |
| `cargo test --workspace` | 570 passed、362 ignored，11 组 doc-tests 完成；library 单测 23/23、两个新增数据库还原单测和 DAG 门禁通过，退出 0 |
| organizer-probe Clippy | `cargo clippy -p vane-server --all-targets --features organizer-probe -- -D warnings`，退出 0 |
| 隔离同步 | `cargo test -p vane-sync --test sync_pg -- --ignored --test-threads=1`，59 passed、0 failed、0 ignored，退出 0 |
| 隔离入库请求 | `cargo test -p vane-server --test pg_admin library_cases:: -- --ignored --test-threads=1`，43 passed、0 failed、0 ignored，186 filtered out，退出 0；包含手动、cron、事件批次、CLI 和真实 Python 子进程请求链路 |
| 隔离受管文件 | 同一 pg_admin 的 `managed_` 筛选，2 passed、0 failed、0 ignored，227 filtered out，退出 0 |
| 隔离预热 | 同一 pg_admin 的 `prewarm_` 筛选，18 passed、0 failed、0 ignored，211 filtered out，退出 0 |
| 隔离恢复保护 | 同一 pg_admin 的 `recovery_cases::` 筛选，7 passed、0 failed、0 ignored，222 filtered out，退出 0 |
| 文档与 diff | 87 份文档、1078 个本地链接、185 个章节锚点及 `git diff --check` 通过 |

最终命令、结果及日志路径保存在 `/tmp/vane-redesign58-library-entity-results.json`，逐项日志为 `/tmp/vane-redesign58-library-entity-{fmt,clippy,workspace,probe-clippy,sync-pg,library-pg,managed-pg,prewarm-pg,recovery-pg,docs,diff}.log`。全部检查使用 `CARGO_INCREMENTAL=0`、`CARGO_BUILD_JOBS=2`。

专用隔离 PostgreSQL 18.6 容器 `vane-redesign58-01a25647`，夹具角色 `vane_fixture`，只连接本机 `127.0.0.1:32769`。新空白库 `vane_library_entity_sync_01a25647` 执行同步，另一个新空白库 `vane_library_entity_01a25647` 执行受影响管理链路；最终两个库实际成功迁移数均为 33。数据库测试显式设置 `VANE_TEST_DATABASE_URL` 并执行 `--ignored`，脚本拒绝零用例结果。全部上游、媒体端及云端写入使用离线 Mock；没有生产连接、真实媒体操作、部署或切换。完整物化应用编排仍是下一独立子批；管理闭环、统一替换与交付尚未完成。Missing、实际自动 unlink、恢复未知意向和容量/NAS/长稳维持原范围。
