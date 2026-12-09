# 凭据恢复日志只读核验验证

2026-12-10。提交前基线 `3b60333`，本批没有新增迁移。验证对象是 current held 代次的逐账号核验与实际文件保护；完整门禁与受影响隔离回归均通过。本批不包含在 `fbf2924` 固定候选中，也不代表凭据日志已归档或完成处置。

## 行为与故障断言

[cloud 核验契约](../cloud-access.md#凭据日志的逐账号只读核验)规定受检输入、文件观察及无刷新身份探针；[恢复准入](../recovery-admission.md#凭据日志的重新授权前置)保留 pending 独立阻断。

- 实际管理 API、当前数据库凭据与离线驱动贯通。没有本代次同身份证明拒绝；旧 pending 输入版本 99、恢复后新授权版本 2 可经过证明核验，不以版本大小判断资格。完整 pending 与 tmp 重复字节原样保留，数据库账号、身份与授权审计不改写；重启保持保护。
- 账号配额等待后重新读取身份/会话/版本/密文；等待中重新授权时拒绝发送旧凭据。全局 HTTP 闸门的具名事实检查在等待后执行，拒绝时释放许可。核验取消不产生凭据或文件效果，刷新会话锁最终释放，后续操作可继续。
- 领域还原拒绝错误 UUID/代次、非规范字符串整数、无效摘要、名字、排序、混合版本、过量源、硬链接、非私有模式和非法对象时间。身份与超出安全整数范围的版本、inode 均保留字符串。
- 固定 fd 读取验证精确密文、AAD 与原内存记录，前后检查文件元数据、名称集合、父和根身份；相同字节替换到新 inode 产生新证据。软链、硬链接、目录/根替换、权限改变、陌生文件和过量重复日志拒绝且保留原字节。
- `verify-restore` 实际子进程核验日志，不重放或改写；纯文件专项证明没有目录时不创建、不获取写锁、不 fsync，私有只读目录仍可核验。整体恢复在核验前后检查实际目录及内存一致性，证据包含凭据目录身份；未知文件继续阻断。
- 实际 CLI 仅使用账号 UUID 调用管理接口，拒绝文件路径和额外参数，不启动服务端或加载本地密钥。非秘密证明字段命名为 `authorization_evidence`，保留通用 Token/Cookie/Authorization 脱敏规则。控制台显示原版本与当前身份，刷新清除旧核验，不提供开放或处置按钮。

## 检查结果

| 检查 | 当前结果 |
| --- | --- |
| cloud 日志领域 | 5 passed |
| 全局发送检查专项 | 1 passed |
| 加密文件专项 | 7 passed |
| 实际 CLI 专项 | 1 passed |
| 新增隔离管理专项 | 4 passed |
| 前端类型、lint、build | 通过 |
| 最终离线浏览器 | 34 passed |
| fmt、完整 workspace/all-targets Clippy | 通过 |
| 完整工作区 | 615 passed / 391 ignored；11 组 doc-tests 完成 |
| 无 test-hooks 生产 lib/bins | 通过 |
| 隔离存储 pg_integration | 33 passed |
| 完整隔离 recovery_cases | 21 passed |
| 隔离 cloud_refresh_cases | 2 passed |
| 隔离 pg_server/token_recovery | 1 passed；真实 PostgreSQL CAS 与重启恢复 |
| 独立受限运行身份 | 1 passed |
| 工作区内默认部署 Python | 54 passed / 1 skipped |

专项结果在本机 `/tmp/vane-credential-review-targets.json`，最终门禁结果在 `/tmp/vane-credential-review-final-gates.json`；所有命令退出码为 0。本文件保存长期证据，不以临时路径作为唯一依据。Cargo 以 `CARGO_BUILD_JOBS=2` 串行执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline -- -D warnings`、`cargo test --workspace --offline` 与 `cargo check --workspace --lib --bins --offline`。依赖真实数据库的测试显式带 `-- --ignored --test-threads=1`，没有把默认忽略当作通过。

隔离 PostgreSQL 存储使用任务专用 `vane_credential_auth_storage_01a25b78`，管理用例创建并清理独立子库，上游为离线 Mock。运行身份门禁另起独立 PostgreSQL 18 容器，在 finally 清理容器和卷；未修改既有真实服务身份。前端执行类型检查、lint、build 及实际离线 Chromium 测试，跟踪的构建产物与源码同步提交。

最初 CLI 回归发现通用秘密脱敏将 `authorization` 整体隐藏，已修正非秘密证明输出字段并通过复验；最初浏览器进程被 macOS 沙箱 MachPort 权限阻止启动，按隔离测试权限重跑后通过。这些失败轮次不计为功能通过。

## 验证边界

本批保留所有原 pending/tmp，不复制归档、不保存准备或完成审计、不调用 `recover_pending` 或 `Journal.remove`，成功核验仍独立阻断开放。未修改真实 RC8、数据库、媒体目录、Jellyfin 或网盘。当前数据库/密钥备份与只读文件检查不能替代配套 `/data` 快照恢复验收；后续保留原件的复制归档协议须继续覆盖部分副本、取消、崩溃、最终事务失败及三种密钥的成套恢复。
