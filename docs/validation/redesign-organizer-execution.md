# organizer 执行与恢复服务本地验证

日期：2026-12-09。范围：接续第 6 项的完整整理执行子批，起点 `ad10ebc`；观察子批证据见[前批记录](redesign-organizer-observation.md)。契约见[KEEP 执行器](../inbox-organizer.md#keep-执行器)，实际进度见[项目状态](../status.md)。本批没有数据库迁移或真实实例切换。

## 实现与保护

`ExecutionRun` 受检还原计划、journal、环境、修订和固定执行 ID。`ExecutionAdmissionService` 拥有预演消费、新建保存、显式恢复和原规则/环境/处置资格，保存后才返回接受；恢复复读不能把执行转移到已锁定的另一规则。`ExecutionService` 拥有完整观察、取消检查、派发前提交、回执提交、效果核验和故障分类。适配器保留原会话锁顺序、共享 cloud、确定鉴权拒绝后的受管凭据处理、原子完成交接和生命周期，没有新建独立凭据或配额。

新增 8 项执行故障测试覆盖派发 checkpoint 失败零网络效果、完整逐步提交、未知 mkdir 效果、崩溃后固定 move 核验、限流立即保存、未发送取消、回执提交失败和回执后绑定改变。另新增 6 项受理/实体测试，覆盖摘要冲突、已消费预演、观察后准入改变、已处置取消保护、原 claims/运行身份、两次读取间规则改变，以及负修订和异计划 journal 拒绝。

首轮仅执行服务单测为 62/62。加入准入子服务后，首次完整 Clippy 发现新测试的 `MutexGuard` 跨 await 作用域；改为词法块结束锁作用域，没有放宽 lint。初始日志 `/tmp/vane-redesign58-organizer-execute-clippy-initial.log` 不计为最终通过证据。

## 验证结果

| 检查 | 最终结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 退出 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 退出 0 |
| `cargo test --workspace` | 566 passed、362 ignored，11 组 doc-tests 完成，退出 0；organizer 单测 68/68 |
| organizer-probe Clippy | `cargo clippy -p vane-server --all-targets --features organizer-probe -- -D warnings`，退出 0 |
| 隔离整理回归 | `cargo test -p vane-server --test pg_admin organizer_ -- --ignored --test-threads=1`，60 passed、0 failed、0 ignored，169 filtered out，退出 0；实际执行 495.19 秒 |
| 文档与 diff | 86 份文档、1070 个本地链接、180 个章节锚点及 `git diff --check` 通过 |

最终命令、退出码和日志路径保存在 `/tmp/vane-redesign58-organizer-execute-results.json`，逐项日志为 `/tmp/vane-redesign58-organizer-execute-{fmt,clippy,workspace,probe-clippy,organizer-pg,docs,diff}.log`。使用 `CARGO_INCREMENTAL=0`、`CARGO_BUILD_JOBS=2`。

专用隔离 PostgreSQL 18.6 容器 `vane-redesign58-01a25647`，专用库 `vane_organizer_execute_01a25647`，仅本机 `127.0.0.1:32769`、夹具角色 `vane_fixture`。所有网盘写入和外部 HTTP 使用离线 Mock，没有真实凭据或媒体操作。库测试显式执行，没有把默认忽略或零用例过滤计为通过。library 规则与物化、管理闭环和统一交付仍待后续子批；Missing、自动 unlink、未知意向保护及容量/NAS/长稳保留原边界。
