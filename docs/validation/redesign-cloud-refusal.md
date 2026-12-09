# cloud 受管刷新拒绝本地验证

范围：接续第 5 项受管刷新拒绝子批，起点 `2d3de40`。行为以[cloud 契约](../cloud-access.md)为准，实际进度见[项目状态](../status.md)。沿用迁移 0033，仅本地实现与隔离验证，没有真实实例切换。

## 复现与实现

真实 App 的共享 CredentialSource 加载持久过期凭据，离线驱动进入 refresh 后在 semaphore 等待。取消调用方，再放行 `RefreshThrottled`；原实现受管刷新继续运行，但只保存刷新冷却，同步冷却为 None。原样本 0/1，退出 101，见 `/tmp/vane-redesign58-refresh-repro.log`；失败不计为通过证据。

Token 服务直接拥有同步暂停和固定拒绝意向，账号端口原子延长两个期限；调用方取消不影响已发出的受管刷新。构造强制共享 governor，UpstreamCalls 和 resolver 从 Token 服务取同一实例。配对写入只交给 Token 服务，通用冷却 sink 不取得它；失败仍保护迟到观察，并先重试原事件再允许下一次刷新。后台与退出收尾使用同一重试路径。较新事件身份及已接受策略保留，旧确认不清除较新 429。

新增忽略测试覆盖取消、317 秒策略、热更新与实际 App 重启种子；约束注入覆盖单条 UPSERT 原子失败、原期限重试、零重复刷新，以及播放期限、窗口、凭据和版本保留。governor 单测覆盖配对意向不进入通用 sink、迟到观察、条件确认及新 429 的 AIMD。原凭据轮换、并发刷新与恢复保护套件继续保留。

## 最终验证

全部最终命令退出 0；套件之间有交集，不重复累加。

| 检查 | 结果与证据 |
| --- | --- |
| 必需 Rust 门禁 | fmt、完整 Clippy 通过；最终注释补验见 `/tmp/vane-redesign58-refusal-fmt-closeout.log`、`/tmp/vane-redesign58-refusal-clippy-closeout.log` |
| 完整工作区 | 547 项通过、362 项默认忽略，11 组 doc-tests 完成；`/tmp/vane-redesign58-refusal-workspace-retest.log` |
| 可选整理工具 | organizer-probe 全目标 Clippy 通过；`/tmp/vane-redesign58-refusal-probe-clippy-retest.log` |
| 新增拒绝窗口 | 2/2 通过；`/tmp/vane-redesign58-refusal-refusal-pg-retest.log` |
| 空白管理库 | pg_admin 229/229 通过；`/tmp/vane-redesign58-refusal-admin-pg-retest.log` |
| 刷新与播放库 | pg_server 7/7 通过；`/tmp/vane-redesign58-refusal-server-pg-retest.log` |
| 独立同步库 | sync_pg 59/59 通过；`/tmp/vane-redesign58-refusal-sync-pg-retest.log` |
| 文档与差异 | 84 文档的 1058 个本地链接、176 个章节锚点及 `git diff --check` 通过 |

完整命令、数据库与退出码见 `/tmp/vane-redesign58-refusal-gates-retest-results.json`；最终注释与文档补验见 `/tmp/vane-redesign58-refusal-closeout-results.json`。最后只修正数据库端口的 API 注释，没有执行逻辑变化；已通过的工作区与数据库套件不因该注释再次重复。

首次修复后专项为 1/2：存储失败场景通过；取消场景通过两个冷却、策略与零重复刷新断言，但重启夹具仍持有旧 App，触发凭据日志的“已占用”保护。夹具改为完整释放旧 App、保留数据目录后再启动新 App，没有放宽日志独占或恢复保护。失败见 `/tmp/vane-redesign58-refusal-refusal-pg-final.log`；最终完整复验见 `/tmp/vane-redesign58-refusal-refusal-pg-retest.log`。中间编译检查包含新增夹具修正和修改进行中的旧编译产物，不计为最终门禁。

专用 PostgreSQL 为容器 `vane-redesign58-01a25647`，PostgreSQL 18 Alpine，localhost 32769；每个新增场景创建独立库并清理。HTTP 与刷新响应均使用离线 Mock，不使用真实凭据。构建使用 CARGO_INCREMENTAL=0、CARGO_BUILD_JOBS=2。

拒绝意向没有新增磁盘日志，持续存储失败或强制退出仍只恢复最后已提交期限；不将未完成写入宣称持久成功。未知整理写入、恢复后的未决本地意向和凭据恢复日志继续保护。Missing、自动 unlink、容量/NAS/长稳及第 6–8 项仍保持原范围。
