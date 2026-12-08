# cloud 账号实体与凭据端口本地验证

范围：接续路线第 5 项的实体与端口子批，起点为 `2fe733d`。实际接续进度以[项目状态](../status.md)为准，行为见[cloud 契约](../cloud-access.md#窄端口与不变量)。本批沿用 0033 schema，没有推送、部署、真实实例切换或真实网盘请求。

## 实现与故障边界

`Account/AccountParams`、`RateLimits/QuotaParams`、凭据实体与 `CredentialStore` 从 core 迁入 cloud。驱动、数据库、同步、事件、播放、授权和管理适配器已实际改用 cloud 类型，core 不再提供别名。配额默认值来自同一常量；错误归属 cloud，由数据库和同步适配器类型化包装，实体不变量损坏仍是物化的致命错误。

账号还原保留受检配额版本，插入已还原实体也保存该版本。凭据快照私有封装，构造校验正整数 BIGINT 范围；账号还原和存储端口复用该入口。CAS 冲突、密文 AAD、绝对刷新到期时间和 journal 格式保持原契约。凭据 JSON 与 backend 错误显示固定安全信息；底层 source 保留，但不能用完整错误链展示敏感输入。

原账号/配额与凭据测试随实现迁入，原断言保留；新增离线账号还原用例覆盖凭据版本 0、配额版本 0、非法 qpm 和版本保留，新增错误展示用例覆盖带敏感值的输入和 backend。隔离存储的并发配额测试同时验证重新插入受检实体不重置其版本。源码迁移中的编译错误与第一次 Clippy 的冗余 Ok/? 提示已修正，只记录最终源码通过结果。

隔离库首轮 31/32 通过；AAD 用例原先以 Display 中的“authentication failed”识别解密错误，与固定安全展示冲突。该断言已改为检查 backend source 的 `DbError::Core(CoreError::Crypto(AuthenticationFailed))`，同时要求公开文本固定且不含 token。复制密文仍须认证失败，没有删除或放宽 AAD 保护；首轮失败不计入最终通过证据。

完整管理组首轮 221/222 通过。旧 cron 配置/只读水位用例没有隔离已迁入的持久 worker，后台分配运行后使配置 PATCH 返回 task_busy；已在该用例创建任务前暂停 worker，并移除“增量 cron 尚不可调度”的旧注释。配置、配额、拒绝与单调水位断言保留；真实调度和忙碌/固定运行保护仍由独立管理用例验证。该首轮失败也不计入最终通过证据。

完整管理组第二轮 218/222 通过，另外三个配置/根归属用例被后台 worker 分配运行，关闭用例仅等待运行计数和锁，尚未证明已进入 30 秒延迟列举。上述四项及 cron 配置用例改用独立数据库，配置用例在创建任务前暂停 worker；显式运行仍由原固定请求派发。关闭用例先派发 request_id，再观察 Mock 的实际列举调用，然后验证 300 ms grace、强制中止数量和任务锁释放。五项逐一复验均为 1/1，通过退出码为 0；没有放宽生产忙碌、锁或关闭行为，也没有删除原不变量断言。第二轮完整失败仍保留，不计入最终通过证据。

收尾完整组在累积主夹具库再次出现目录过滤/分页与管理写入两项 FAILED，已在观察到失败后停止该轮测试；该轮退出码 101 包含对已确认失败测试进程的终止，不能视为完整执行结果。两项未改断言，改用全新专用主夹具库分别复验，均为 1/1、退出码 0。最终完整管理组使用另一个空白专用主夹具库，避免历史夹具的请求与 worker 干扰；原失败日志保留，不将分组结果拼接为一次完整通过。

## 验证

最终必需门禁及隔离回归均通过；没有把早先失败或中止的整组计为通过。各组相互独立，不累加有交集的专项测试。

| 检查 | 结果 | 最终日志（本机） |
| --- | --- | --- |
| fmt | 退出码 0 | `/tmp/vane-redesign58-account-fmt-closeout.log` |
| workspace Clippy | 退出码 0 | `/tmp/vane-redesign58-account-clippy-closeout.log` |
| workspace test | 544 通过、355 默认忽略，11 组 doc-tests；退出码 0 | `/tmp/vane-redesign58-account-workspace-closeout.log` |
| 存储 pg_integration | 32/32，退出码 0 | `/tmp/vane-redesign58-account-db-final.log` |
| 刷新/播放 pg_server | 7/7，退出码 0 | `/tmp/vane-redesign58-account-server-pg.log` |
| 同步 sync_pg | 59/59，退出码 0 | `/tmp/vane-redesign58-account-sync-pg-isolated.log` |
| 管理 pg_admin | 222/222，退出码 0；最终在空白专用主夹具运行 | `/tmp/vane-redesign58-account-admin-pg-fresh.log` |
| 可选 organizer-probe Clippy | 退出码 0 | `/tmp/vane-redesign58-account-probe-clippy-closeout.log` |
| 文档与空白检查 | 82 份文档、1053 本地链接、177 锚点；无错误；`git diff --check` 通过 | 本地检查输出 |

五个受影响夹具用例逐项为 1/1，目录/管理写入的空白库复验两项各为 1/1；这些单例不在完整 222 项之外重复累计。最终必需门禁和五个用例的退出码见 `/tmp/vane-redesign58-account-closeout-results.json`；完整管理与可选 feature 结果见 `/tmp/vane-redesign58-account-fresh-results.json`；两项新库单例结果见 `/tmp/vane-redesign58-account-console-fresh-results.json`。

原始日志保留在本机 `/tmp/vane-redesign58-account-*.log`，逐组退出码保存在 `/tmp/vane-redesign58-account-results.json`。隔离容器为 `vane-redesign58-01a25647`、PostgreSQL 18 Alpine，localhost 端口核实为 32769。只使用本 goal 夹具；外部 HTTP 采用离线 Mock。Cargo 使用 CARGO_INCREMENTAL=0、CARGO_BUILD_JOBS=2，数据库 test-threads=1，测试内部并发断言保留。最终管理主夹具为 `vane_cloud_account_admin_01a25647`；两个新增失败的单例复验使用 `vane_cloud_account_console_01a25647`，同步全组使用 `vane_cloud_account_sync_01a25647`。各用例自行创建的临时数据库按原 helper 清理。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p vane-server --all-targets --features organizer-probe -- -D warnings
cargo test --workspace
# 以下数据库命令均设置 VANE_TEST_DATABASE_URL 为本 goal 的专用 localhost 地址
cargo test -p vane-db --test pg_integration -- --ignored --test-threads=1
cargo test -p vane-server --test pg_server -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin -- --ignored --test-threads=1
cargo test -p vane-sync --test sync_pg -- --ignored --test-threads=1
```

## 接续边界

本批不改变固定请求/运行身份、精准目标、受管文件保护或未知副作用证据。未知整理写入、恢复后的未决本地意向和凭据恢复日志继续保护；430004 与成功空 data 仍为 Unknown，自动 unlink 关闭。

第 5 项继续核查同步与 Cookie 事件的等待后账号/凭据复核；本证据不以 Token 编排器已有保证替代这些链路的验证。第 6–8 项、完整 R3、Missing、消失目录、容量/NAS/长稳尚未完成。
