# 未知 mkdir 当前名称核验验证

日期：2026-12-10。基线 `ff9e564ff9f26acf500a11c4b20bc0e74db82588`，本子批源码指纹 `dc93a2eaa0d14c470405b00e2da72bec8c9afda62a781006eedeb1755f942851`。完整 Rust、隔离 PostgreSQL 和浏览器门禁已通过；本增量已纳入 `4fc0bfd` 新固定镜像并完成[完整恢复矩阵](recovery-current-directory-candidate-2026-12-10.md)，旧候选结果保持原范围。

## 功能边界

独立 `current_directory` 模式只接受一个 IN_FLIGHT mkdir：原回执或管理员明确目录 ID、同一原父目录、目录为空，仅名称可变。候选不重用根/baseline/VERIFIED 身份。受检 `ReviewSubject` 由领域资格派生；扫描先在原父列表确认 ID、类型、大小和 SHA1，再读取候选内容，不直接按输入 ID 遍历跨根或既有归档子树。

review 始终 v3，绑定身份来源、父 ID、名字与完整世界；`observed_mtime` 为空。还原重新构造完整世界，重新核验版本、位置、身份、范围及摘要。v1/v2 JSON/hash 和原 journal 保持。确认只保存独立终止、revision+1 和匹配审计，未知步骤、回执、取消、claims、冻结范围保持，未完成或交接不补写。终态同确认零上游读取，错模式/目录 ID/hash 拒绝。

## 实际门禁

| 检查 | 实际结果 | 耗时 |
| --- | --- | --- |
| fmt check | 通过，实际退出码 0 | 1.74 秒 |
| 完整 workspace/all-targets Clippy，`-D warnings` | 通过，实际退出码 0 | 200.42 秒 |
| 完整工作区测试 | 672 项通过、426 项忽略，11 组 doc-tests，实际退出码 0 | 987.74 秒 |
| 无 test-hooks 生产 lib/bin 目标 | 通过，实际退出码 0 | 56.78 秒 |
| 完整隔离整理处置 | 21 项通过、0 项忽略，实际退出码 0 | 173.24 秒 |
| 隔离浏览器会话 | 8 项通过、0 项忽略，实际退出码 0 | 5.09 秒 |
| 受影响隔离恢复 | 47 项通过、0 项忽略，实际退出码 0 | 350.24 秒 |

前端 typecheck/lint/build 全部退出 0；39 项完整离线浏览器通过。完整整理处置包含新目录模式 3 项包装、原文件模式 3 项及全部旧布局；新真实 HTTP/PG 浏览器在有/无回执两套场景中执行真实登录、CSRF、取消确认、回放、刷新和 390px/CSP。共享存储行锁回归已覆盖三模式，并验证等待期间账号失效拒绝结算。目录回归独立核对当前账号、根替换、三处落库失败和取消持行锁的原事实/审计不变。

organizer 单元总计 80 项（已包含在工作区结果），新领域 4、应用服务 1、完整扫描 2 项。新增测试覆盖同名/异名、回执/管理员 ID、完整世界与空目录、原 journal/hash 保留，以及重算摘要的跨父伪造。

部署 Python 72 项成功、1 项镜像环境用例按条件跳过；随后同一新候选的实际 Compose 1 项通过、无跳过。备份夹具已扩展为 14 executions / 8 dispositions，保持 v1/v2，并增加有/无回执 v3、同步审计和重算摘要的跨父伪造；24 类持久记录损坏与 10 张整理表清单计数伪造均已有负向用例，实际新镜像备份、三密钥与 Compose 演练已通过，精确输入和结果见上方候选记录。

## 证据和范围

日志与汇总：`/tmp/vane-directory-console.log`、`/tmp/vane-directory-console-results.json`、`/tmp/vane-directory-web-checks.json`、`/tmp/vane-directory-pg-initial.log`、`/tmp/vane-directory-final-results.json`、`/tmp/vane-directory-deployment-results.json`。完整检查使用 `CARGO_BUILD_JOBS=2` 串行、locked/offline。数据库使用已存在的隔离 PostgreSQL 容器，每个场景独立 UUID 数据库和临时目录；网盘读取与写调用计数均为本地 Mock。

HTTP 回归核对模式/hash 不互换、名称变化需重验、错误身份/正文拒绝、三会话锁与规则退役；三处落库失败、取消持行锁均不残留处置、revision 或审计。v3 损坏同步改审计后仍拒绝恢复/准入。共享存储测试另覆盖三模式在账号行锁后重查资格。

未操作真实 RC8、Jellyfin、媒体盘或网盘写入。任意目录移动/内容或整体布局偏离、无法确认身份、Missing 协议、消失目录子树和性能/NAS 保持未完成；不能把本子批当作完整 R3 或整体 Goal 完成。
