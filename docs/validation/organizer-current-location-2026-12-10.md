# 未知整理的原文件当前位置核验

2026-12-10。本地源码接续 `19e757dd59d3dedeebd54c65bb2a47e986085189`；默认动作前后核验保持。沿用 schema 0001–0037、0026 处置/审计，不改写历史未知 journal。当前固定候选仍为 `78518eb` / `sha256:5a321bc0…`，本批及父路径阻挡增量尚未纳入；旧镜像证据见[当前候选](recovery-local-management-2026-12-10.md)。真实实例未切换。

## 问题与边界

原 move/rename 文件保持相同身份和内容，但在完整已知扫描范围内被移到另一个位置或改名时，默认 before/after 核验拒绝，管理员无法显式终止剩余计划。

新增 `current_location` 模式仅接受原文件在原 source/target 根、原计划已扫描收件箱目录或 VERIFIED 创建目录中的当前位置。原文件类型、大小、SHA1 保持；只有该文件的父 ID、名字和合法 mtime 可变，其他对象仍逐项匹配完整原布局。已遍历父范围只从受检 plan 派生，不把 baseline 内的既有归档目录当作可遍历目录。新增目录、未遍历归档、跨根、缺失/额外对象、内容或其他对象变化、mkdir、绑定失效或读取失败仍保护。

当前模式总是使用 review v2/current_location 并绑定 location；即使恰好匹配原 before/after，也不能互换两种模式的确认。默认 v1 的 JSON/摘要保持。恢复从原 journal 重建完整世界、应用受检位置/mtime、重新核对整个 snapshot。确认后只关闭剩余计划，原 IN_FLIGHT/回执、取消请求、已验证前缀、journal/hash、claims 和冻结范围保留；处置和 revision+1/审计在同一短事务内，无事务内网络。终态同确认回放不读上游。契约见[当前位置核验](../organizer-disposition.md#原文件的当前位置核验)。

## 定向验证与修正

领域新增 4 项、应用服务新增 1 项覆盖范围、身份/内容/其他对象、模式摘要、默认旧摘要、伪造快照、未知记录保留、变化后重新确认、观察失败和绑定窗口。首轮夹具试图把 IN_FLIGHT 直接标为 CANCELLED，被既有领域规则拒绝；修正为核验拒绝该状态改写、保留 NEEDS_REVIEW，原规则未放宽。领域定向最终 15 项通过（包含既有及过滤命中的相关测试），日志 `/tmp/vane-current-location-domain.log`。

首轮隔离新增三项失败，原因是新夹具固定修改文件 100，而实际受检计划的第一项为文件 101。核验正确拒绝了其他对象变化；修正为从 journal 当前命令取得文件 ID，不按测试输入顺序猜测。日志 `/tmp/vane-current-location-pg.log` 保留；修正后 3 项通过，日志 `/tmp/vane-current-location-pg-corrected.log`：

- 实际 HTTP/独立 UUID PostgreSQL：move/rename × 有/无成功回执四组合；模式/摘要互换、位置变化、无效字段、三个会话锁、退役规则、取消请求、完整原 journal/claims/审计、占用解除、无交接、重启拒绝恢复。既有归档子树未被读取，外来文件保持。
- PostgreSQL 故障窗口：未遍历父目录、内容/其他对象、缺失/额外对象拒绝；处置插入、revision 更新和审计三处失败全部回滚；持行锁时取消提交没有留下处置。损坏模式/版本、位置或 world_hash 拒绝恢复和准入；原日志保留。
- 实际浏览器 → Vane HTTP → PostgreSQL：真实登录与 CSRF、模式切换清除核验、取消不提交、显式确认与持久处置、同确认幂等、错模式拒绝、刷新恢复、移动宽度和 CSP。Node 子回归实际 1 项通过，外部网盘仅 Mock，无写调用。

前端 typecheck/lint/build 通过，编译资产已同步。离线定向 2 项通过，完整浏览器 38 项通过；日志 `/tmp/vane-current-location-browser-focused.log`、`/tmp/vane-current-location-browser-full.log`。实际与离线移动截图位于 `target/web-console-review/organizer-current-{real,MOVE_FILE,RENAME_FILE}.png`，已检查文件名/父 ID、换行与显示位置；截图为本地验证输出，不提交。

## 最终门禁

首次完整 Clippy 指出旧测试辅助调用中多余的同类型转换，已移除；日志 `/tmp/vane-current-location-final-clippy-first.log` 和原结果保留。最终全部门禁真实退出码为 0：

| 检查 | 结果 | 耗时 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | 通过 | 1.75 秒 |
| 完整 workspace/all-targets Clippy（locked/offline，`-D warnings`） | 通过 | 76.82 秒 |
| 完整工作区测试（locked/offline） | 665 项通过、423 项默认忽略，11 组 doc-tests | 950.54 秒 |
| 无 test-hooks 的 workspace/lib/bins 生产目标 | 通过 | 70.17 秒 |
| 隔离 PostgreSQL 整理处置 | 18 项通过，含新增三项及既有回归 | 156.59 秒 |
| 隔离 PostgreSQL 浏览器会话 | 8 项通过 | 5.17 秒 |
| 隔离 PostgreSQL 恢复（镜像三密钥场景另列） | 47 项通过 | 355.48 秒 |

结果 `/tmp/vane-current-location-final-results.json`，日志 `/tmp/vane-current-location-final-{fmt,clippy,workspace,production,organizer,sessions,recovery}.log`。脚本另核对准确测试数、11 组 doc-tests 和三项新增 PostgreSQL 场景，源码指纹在全部门禁前后保持。`CARGO_BUILD_JOBS=2` 串行，不绕过 hooks；定向 3 项已包含在 18 项中，不重复累计。文档本地链接/锚点和差异检查通过。

源码 SHA256 `71ba42a192c3eb06ca4ae159ae1a399d239308e1333c7669346f23dd3238c3d0` 包含 Rust/Cargo/SQL、前端源码、测试和编译资产。无新增 SQL、Cargo 或部署 Python 变更。本批不构成任意布局修复或完整 R3/Goal 验收；Missing 实验、消失目录子树、真实性写操作与切换、性能/NAS 保持各自范围。

本子批之后已收拢 `cca779d` 新固定候选并完成[完整隔离恢复矩阵](recovery-current-location-candidate-2026-12-10.md)；本页原源码与检查结果保持原范围。
