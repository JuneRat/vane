# organizer 完整观察服务本地验证

范围：接续第 6 项的观察与恢复布局构造子批，起点 `c98e359`。契约见[整理业务](../inbox-organizer.md#目录与快照安全)，实际进度见[项目状态](../status.md)。本批没有数据库迁移或真实实例切换；写入执行与 library 规则、物化编排继续按独立子批推进。

## 实现与故障保护

`vane-organizer::CompleteScan` 通过 `DirectoryReader` 接收共享 cloud 的分页事实，拥有完整计数、游标、唯一 ID、父目录、深度与全轮工作预算。预演和执行布局读取由 server 适配器调用同一服务。布局只在确认已知目录身份后遍历，现有归档子树保持不读取；原源/目标根不能以子条目出现，持久创建回执只授权精确的动作后身份。未知写入的既有核验、处置和 journal 状态不变。

原扫描测试迁入业务域，新增全轮空目录页预算、类型化读取失败、嵌套目录身份变化和持久 mkdir 回执身份测试。首次检查发现两个测试 ID 构造缺少借用；首轮单测 52/53，新增目录夹具错误地使用文件体积，和 journal 创建目录的零体积不符。修正夹具后执行最终门禁，未放宽身份或布局断言。初始失败日志为 `/tmp/vane-redesign58-organizer-observe-clippy-initial.log`、`/tmp/vane-redesign58-organizer-observe-unit.log`，不计为通过证据。

公开域接口另校验 journal 与计划的摘要及规则身份，来自另一份计划的合法 journal 在任何读取前被拒绝；新增测试断言全轮页计数仍为零。该保护在首轮工作区测试运行期间加入，因此最终结果使用包含此保护的补验，首轮不充作最终源码证据。

## 验证结果

最终检查均退出 0，源码包含计划/journal 绑定保护。套件之间的交集不重复累加。

| 检查 | 结果与证据 |
| --- | --- |
| 必需 Rust 门禁 | fmt、完整 Clippy 通过；`/tmp/vane-redesign58-organizer-observe-{fmt,clippy}-final.log` |
| 完整工作区 | 552 项通过、362 项默认忽略，11 组 doc-tests 完成；`/tmp/vane-redesign58-organizer-observe-workspace-final.log` |
| 整理隔离回归 | 60/60 通过，含执行、取消、恢复、只读核验、处置和固定交接；`/tmp/vane-redesign58-organizer-observe-organizer-pg.log` |
| 可选探针 | organizer-probe 全目标 Clippy 与 11/11 隔离用例通过；`/tmp/vane-redesign58-organizer-observe-probe-{clippy,pg}.log` |
| 文档与差异 | 85 份文档、1065 个本地链接、179 个章节锚点及 `git diff --check` 通过 |

命令与退出码见 `/tmp/vane-redesign58-organizer-observe-results.json` 和 `/tmp/vane-redesign58-organizer-observe-final-results.json`。数据库使用容器 `vane-redesign58-01a25647` 的 PostgreSQL 18，localhost 32769、新建专用库 `vane_organizer_observe_01a25647`；上游使用离线 Mock，无真实凭据、云端或媒体写入。数据库过滤确认实际执行 60 项及 11 项，不把零用例过滤或缺少连接配置视为通过。构建使用 CARGO_INCREMENTAL=0、CARGO_BUILD_JOBS=2。

本批只有 Rust/Cargo 和文档改动，没有前端、Python 或数据库表结构变化。完整整理写执行、library 规则及物化编排仍待后续子批；第 6–8 项和整个 goal 尚未完成，Missing、自动 unlink、容量/NAS/长稳及恢复未决意向继续保留原边界。
