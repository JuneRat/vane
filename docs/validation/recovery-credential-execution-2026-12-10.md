# 凭据日志复制执行与结算验证（2026-12-10）

本轮接续 catalogue 文件核验提交 `9a615b6`，验证实际 cloud 应用服务、已提交 PostgreSQL 回执、EXCL 复制/fsync、完成 CAS 和受检内存结算。沿用迁移 0001–0037，不操作真实 RC8、Jellyfin、媒体目录或网盘写接口。管理动作与成套数据盘还原尚未接入；当前候选仍为 `fbf2924`，本批通过不代表整体恢复、真实切换、Missing 协议或 NAS 容量验收。

## 本批断言

- 准备和尝试 INSERT 失败不产生新文件；复制仅接受持久 catalogue 最新未完成尝试，拒绝既有、外来或变化的目标。
- 固定完整依据 fd 与目录，逐份核对旧文件事实和名字集合；实际零长度、精确前缀和部分集合在失败后保留，新尝试复制整套新名字。
- 来源、目标或根/父目录变化拒绝继续；目标名字换成外来软链接时不改写外来字节。原来源字节、inode、mtime/ctime 保留。
- 文件容量等待后重新检查当前授权并执行共享无刷新探针；等待期间授权变化不发送旧凭据，也不产生文件效果。
- 复制取消保持账号锁到文件线程结束，随后可从原准备接续新尝试；完成事务失败保留完整副本和 pending。
- 完成提交后回执丢失继续保护；终态结算从精确历史归档依据还原旧记录，接续不再创建副本，较新 pending 保留。
- 新恢复代次须 fresh 同身份授权；当前代次摘要绑定历史完成与当前布局，后续授权不覆写终态回执。

## 验证结果

最终门禁全部通过，使用 `CARGO_BUILD_JOBS=2` 串行执行；默认工作区移除数据库环境变量，数据库用例仅在明确隔离 PostgreSQL 中执行。生产目标独立检查未启用 test-hooks。

| 检查 | 实际命令 | 结果 |
| --- | --- | --- |
| 格式 | `cargo fmt --all -- --check` | exit 0 |
| 完整 Clippy | `cargo clippy --workspace --all-targets --offline -- -D warnings` | exit 0 |
| 完整工作区 | `cargo test --workspace --offline` | 653 passed / 413 ignored |
| 生产目标（无 test-hooks） | `cargo check --workspace --lib --bins --offline` | exit 0 |
| 隔离恢复 | `cargo test -p vane-server --test pg_admin --offline recovery_cases -- --ignored --test-threads=1` | 43 passed / 0 ignored |
| 凭据重启 | `cargo test -p vane-server --test pg_server --offline token_recovery -- --ignored --test-threads=1` | 1 passed / 0 ignored |
| 取消后的容量与任务锁 | `cargo test -p vane-sync --lib --offline cancelled_filesystem_job_retains_capacity -- --ignored --test-threads=1` | 1 passed / 0 ignored |
| 独立 PostgreSQL runtime 角色 | `python3 /tmp/vane-credential-execution-role-gates.py` | 1 passed / 0 ignored |

完整工作区合计 **653 passed / 413 ignored**，11 组 doc-tests 完成。Rust/Cargo/SQL 源码 SHA-256：`8d3e00c98123e6cb5718d0f868ae3f67e812bbf8fc8f6b5024b63e1eacff590a`。

证据结果：`/tmp/vane-credential-execution-final-results.json`；每项日志为 `/tmp/vane-credential-execution-final-<检查名>.log`。隔离恢复使用 `vane_fixture@127.0.0.1:32769/vane_credential_auth_storage_01a25b78`，测试体各自创建唯一数据库并在结束后清除；运行角色使用独立临时 PostgreSQL 18 容器，在 finally 中移除。原真实实例、账号、媒体目录与网盘写接口未操作。

首轮集成测试直接访问 App 私有 tokens 字段，Clippy 编译拒绝；已改为仅 test-hooks 下可用的窄测试入口。冻结前实际链路 5 项通过、1 项失败，原因是将共享 governor 周期保存的运行窗口和 updated_at 当作不变业务字段；修正后精确比较账号、身份、密文、配额配置和冷却，正常运行窗口仍按既有机制保存。另修正零 pending 时 credential_journal 键不存在的测试断言。失败保留在 `/tmp/vane-credential-execution-initial-clippy.log`、`/tmp/vane-credential-execution-pre-freeze-execution.log` 与对应 JSON，不计最终通过。

完成前同步范围包含全部存在的原来源和已登记尝试，包括旧零长度/部分副本；最终完整副本在 fsync 前失败的场景也可经重新同步再完成。默认文件专项新增 8 项、SettlementReview 领域新增 2 项和容量 reservation 新增 1 项；实际应用链路新增 6 项 ignored PostgreSQL 用例。完整隔离恢复回归包含全部这些新增用例，不以手工复制夹具替代实际执行。
