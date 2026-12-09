# 新还原身份与 prepared 证据验证

2026-12-10，接续 `12a091b` 的独立恢复身份子批。验证范围是当前源码和隔离 PostgreSQL，不包含 `fbf2924` 固定候选、真实 RC8/Jellyfin/媒体目录、网盘写接口或 NAS。

## 行为与数据映射

`vane prepare-recovery --restore-id UUID` 使用调用方保存的新非 nil UUID 作为 epoch，追加 `{"version":1,"restore_id":"UUID"}` prepared 证据，与恢复单例同事务提交。沿用 0028–0036，没有新增迁移；旧式 prepared 的精确空对象继续受检接受。只有当前 keyed held 身份可重试，历史、已开放、旧式无参 epoch 和 nil 拒绝。无参命令保留原同代次接续行为。

准备仅更新恢复单例并追加审计；原账号、密文、身份、配额、授权证明、任务和文件日志保留。备份中的旧 proof 仍绑定旧 epoch，旧授权会话幂等不能为新 epoch 补造证明。当前同身份重新授权后才能核验原日志，pending 继续独立阻断整体开放。

准备保持独占维护 lease、先锁恢复单例再审计、3 秒数据库锁等待与短事务；没有网络、密钥读取或文件效果。取消/失败时回滚，连接关闭释放维护排他资格。只读 `verify-restore` 使用可重复读只读事务核验状态、全部 prepared 证据和引用；现代迁移缺表、失败的迁移记录、丢失 0028 却仍有后续迁移、nil 身份、错误版本/ID/未知字段及丢失状态行继续拒绝。凭据日志输入和授权证明还原复用受检 prepared 引用。

## 专项断言

- 备份式旧 held/proof 在新 ID 下失效；账号、配额、迁移、任务和原审计逐值保留，pending/tmp 精确原字节保留。
- 同 keyed ID 与无参接续保持 epoch、时间戳和原回执；其他历史、旧式、已开放和 nil ID 不重新启用。
- prepared INSERT 失败时初始和已有保护状态全部回滚；锁等待、取消和超时不改变原代次或泄漏维护 lease。
- 当前与历史 prepared 损坏拒绝只读校验；当前损坏还拒绝凭据核验、授权证明还原、重新授权、离线准备、最终开放及 App 启动。实际 `verify-restore` 子进程失败且不回显未知字段中的秘密。
- CLI 参数错误先于数据库访问，重复/缺参/非法/nil/秘密参数固定错误退出 2；有效参数只进入离线数据库连接，忽略无效服务端配置与密钥。
- 独立 runtime 身份对新旧数据库执行真实 CLI 新 ID 准备与幂等重试，验证运行中 lease 拒绝准备及后续受限身份开放。

## 本批门禁

最终源码全部通过。Rust/Cargo/SQL 来源 SHA-256 为 `7a3571db3d1cd4b7f030d533db13c0e876978f99946afa2dce30f684689a66e6`；fmt、完整 Clippy 和工作区测试在最后收紧 schema 校验后重新执行，并确认检查期间来源指纹未变。无 test-hooks 生产检查及下列 PostgreSQL 回归均在最后代码修改之后执行。

| 检查 | 命令 / 范围 | 结果 |
| --- | --- | --- |
| 格式 | `cargo fmt --all -- --check` | 通过 |
| 完整 Clippy | `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| 工作区 | `CARGO_BUILD_JOBS=2 cargo test --workspace --offline` | 627 passed / 398 ignored；11 组 doc-tests 完成 |
| 生产目标 | `cargo check --workspace --lib --bins --offline`，无 test-hooks | 通过 |
| 恢复管理 | `cargo test -p vane-server --test pg_admin --offline recovery_cases -- --ignored --test-threads=1` | 28 passed，包含最终新还原身份 7 项 |
| 存储 | `cargo test -p vane-db --test pg_integration --offline -- --ignored --test-threads=1` | 33 passed |
| 凭据重启恢复 | `cargo test -p vane-server --test pg_server --offline token_recovery -- --ignored --test-threads=1` | 1 passed |
| 独立 runtime 身份 | `cargo test --workspace --offline --test pg_runtime_role -- --ignored --test-threads=1 --nocapture`，覆盖新/旧库 | 1 passed |

PostgreSQL 使用隔离容器 `vane-redesign58-01a25647`、测试角色 `vane_fixture`、回环 32769 和测试库 `vane_credential_auth_storage_01a25b78`；逐用例创建并清理独立数据库。runtime 身份使用另外新建的 `vane-credential-auth-role-01a25b78` 临时 PostgreSQL 18 容器，结束时已由 finally 清理，没有调用真实 Compose 项目。Cargo 检查串行使用 `CARGO_BUILD_JOBS=2`。

早期两处编译类型/导入问题已修正；第一次沙箱连接拒绝未执行任何业务断言。首轮可连接专项为 6 passed / 1 failed，失败来自把 core 停启和离线准备混入同一数据保留断言：唯一变化是运行时配额快照的 `updated_at`。夹具已改为停机后、离线 prepare 前后逐字段比较，没有排除配额字段或时间戳；启动后旧会话幂等另核对账号和 proof 不变。随后专项通过，最后收紧 schema/开放校验后的 7 项又包含在最终 28 项恢复回归中。以上失败轮次不计作通过。

机器结果为 `/tmp/vane-restore-identity-gates.json`，日志为 `/tmp/vane-restore-identity-*.log`；最终必需检查由 `/tmp/vane-restore-identity-required-final.py` 重跑，前轮结果与失败日志独立保留。

`python3 /tmp/vane-docs-check.py` 核对 100 份文档、1164 个本地链接与 213 个章节锚点，全部通过；`git diff --check` 通过。

该子批只完成恢复身份前置。不可改写的日志准备/尝试/完成审计、实际保留原件复制/fsync、catalogue、内存结算、管理处置和 file/env/passphrase 配套数据盘恢复仍待接续；最终新候选须重新固定，不沿用旧镜像验收。
