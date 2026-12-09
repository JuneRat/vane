# 凭据日志 catalogue 文件核验验证（2026-12-10）

来源为持久审计提交 `76d9bac` 后的独立文件核验子批。Journal 接入受检不可变 catalogue、原件与归档的实际密文/AAD/前缀核验、终态保留、启动与只读还原装配，以及受检内存结算端口。普通刷新和清理只处理活动日志，原 pending/tmp 与全部归档保留；没有新增迁移或生产复制、完成编排与管理处置动作。

文件核验逐来源索引取得完整有效依据，固定依据 fd 并逐字节比对存在的全部副本；完整原件/副本必须匹配保存的大小、密文 BLAKE3、账号 AAD 和 expected_version，同一准备的完整依据须还原同一 PendingPersist。陌生名、错误前缀、软/硬链接、非私有模式、零长度普通来源、过量记录、目录变化与终态副本存在性/内容偏离均拒绝。合法还原后对象身份变化重新核验；退役原件缺失不重造，最终完整副本仍必须存在。

新 catalogue 发布先核验实际文件，再比较原 Arc 并要求旧引用只增；迟到发布不能丢失另一账号记录、旧尝试或完成终态。完成回执不能静默清理内存；受检端口只比较自身旧 PendingPersist，较新 pending 保留。legacy `account.pending` 被持久引用时，新刷新使用 UUID 名，普通移除跳过历史文件。

## 门禁

| 检查 | 命令 / 范围 | 结果 |
| --- | --- | --- |
| 格式 | `cargo fmt --all -- --check` | 通过 |
| 完整 Clippy | `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| 工作区 | `CARGO_BUILD_JOBS=2 cargo test --workspace --offline` | 642 passed / 407 ignored，11 组 doc-tests 完成 |
| 生产目标 | `cargo check --workspace --lib --bins --offline`，无 test-hooks | 通过 |
| 完整隔离恢复管理 | `cargo test -p vane-server --test pg_admin --offline recovery_cases -- --ignored --test-threads=1` | 37 passed，含实际配套文件 1 项及既有审计、授权、本地意向、新还原身份与整体准入 |
| 隔离凭据重启恢复 | `cargo test -p vane-server --test pg_server --offline token_recovery -- --ignored --test-threads=1` | 1 passed |
| 独立 PostgreSQL runtime 角色 | `/tmp/vane-credential-auth-role-gates.py`，`pg_runtime_role -- --ignored --test-threads=1 --nocapture` | 1 passed |

PostgreSQL 使用隔离容器 `vane-redesign58-01a25647`、`vane_fixture`、回环 32769 与测试库 `vane_credential_auth_storage_01a25b78`，每个用例建立并清理独立数据库，实际执行 37 个迁移。runtime 角色另建临时 PostgreSQL 18 容器，由脚本 finally 清理；没有调用真实 Compose 项目。Cargo 门禁串行使用 `CARGO_BUILD_JOBS=2`。本批没有修改部署 Python、前端或数据库存储实现，未重复其上一子批基线门禁。

最终 Rust/Cargo/SQL 来源 SHA-256：`917bbab2db318b9afd94e3718d52b51c5fa82064214f36713a42dc87727c1c68`。门禁运行期间指纹未变。机器结果为 `/tmp/vane-credential-files-gates.json`，最终日志为 `/tmp/vane-credential-files-final-*.log`。

20 项文件专项通过，包含 13 项新回归和既有 7 项保护；受检 catalogue 另有 2 项领域回归。覆盖原件缺失后的完整副本恢复、部分副本无依据拒绝、零/部分前缀逐字节检查、匹配密文摘要仍不能绕过 AAD/版本/同一记录、保留终态与活动 UUID 名、已引用 legacy 缺失不重造、终态完整副本/部分尝试内容改变、软硬链接/权限/陌生名、合法还原 inode 变化、缺目录、未提供 catalogue、迟到发布及实际内存旧记录结算/较新记录保护。专项日志为 `/tmp/vane-credential-files-focused-tests2.log`；最终工作区再次执行这些用例。

隔离 PostgreSQL 用例使用真实 0037 审计、实际密文文件、`verify-restore` 子进程、管理 API 和重启。未完成准备及零/部分尝试仍可只读校验但持续阻断；完成后 readonly 可核验，原进程磁盘/内存不一致仍返回 409，重启排除旧 pending。终态部分副本变长后 readonly 失败。原账号、身份、证明、任务、请求、迁移及原文件字节/device/inode/mtime/ctime 保持。

该用例的副本通过显式夹具写入，不作为尚未实施的生产复制/fsync 或完成动作编排验收。内存结算用例调用真实 cloud 服务和真实 Journal 文件适配器，未查询懒连接测试数据库。没有触及真实 RC8、Jellyfin、媒体目录或网盘写接口；候选仍是 `fbf2924`，本批未固定新镜像。后续按[文件步骤](../credential-journal-disposition.md#接续文件步骤)完成登记后的复制/fsync、取消/崩溃、当前授权探针、完成回执接续、API/CLI/控制台及三种密钥成套数据盘还原，再固定新候选。

初轮编译中的模块可见性及测试依赖路径错误已修正。初轮完整 Clippy 在隔离用例访问 App 私有字段时失败，改用现有管理 API 和重启验证，不开放内部状态或跳过检查；失败轮次为 `/tmp/vane-credential-files-gates-first.json` 和 `/tmp/vane-credential-files-first-*.log`，不计作通过。

文档检查覆盖 102 个文件、1174 个本地链接和 219 个章节锚点，零错误；最终差异检查通过。
