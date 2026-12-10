# 未知 mkdir 有限非空内容核验验证

日期：2026-12-10。源码基线 `85255168b19043d3b8c7d0686db03d59618f0039`，本子批源码指纹 `784fb4fad27fc0e5b5cbdc22faa64d186a8b761d856e10d081a9e52826c0fbd8`。本地实现、完整提交门禁与隔离回归已完成。本批尚未构建新固定镜像；`806a241` 的[镜像恢复证据](recovery-current-directory-location-candidate-2026-12-10.md)只适用于 v1–v4。

## 功能与保护范围

独立 `current_directory_contents`/v5 仅接受 RUNNING/NEEDS_REVIEW 中恰好一个 IN_FLIGHT mkdir。目录身份来自原回执或管理员明确 ID，父目录和名称保持原命令。扫描先在原父目录完整列表核对身份，再读候选内容；未知子目录和未遍历归档子树不会继续读取。

候选须含原命令图中明确指向该 mkdir 的 PENDING MoveFile 文件的非空子集。每个文件的 ID、文件类型、原名称、非零字符串大小和 SHA1 保持，只允许父目录变为候选及合法 mtime 变化。其余原对象及 VERIFIED 前缀保持完整世界。空候选、新文件、子目录、其他整理项目的文件、改名、内容变化、候选移动及不完整分页继续拒绝。

逐文件证据按 ID 排序，v5 同时绑定完整世界、目录身份来源和位置。恢复从原 journal 重新派生成员资格并重建世界，重算摘要不能接受越界成员。v1–v4 的序列化、摘要和资格保持，旧模式不能接受 `files` 证据，也不能互换确认。

确认重新扫描全部证据，只保存独立处置、revision+1 和审计；原 journal/hash、未知回执、取消、claims 与冻结范围保持，无网盘写、完成或交接。终态同模式/身份/确认零上游读取，重启仍拒绝恢复原执行。

## 功能检查

- organizer 完整领域测试 92 项通过，包括有无回执、单/多文件子集、12 种拒绝布局、11 种损坏恢复、重算摘要的越界成员、扫描权限和确认变化回归。
- 前端 typecheck/lint/build 均退出 0；完整离线浏览器 39 项通过、0 项跳过，覆盖超出安全整数精度的字符串 ID/大小、有无回执、模式切换清除旧核验、失败后重新确认和刷新。
- 首轮新增隔离 PostgreSQL 3 项包装通过、0 项忽略，实际 HTTP 和真实浏览器有无回执均运行。覆盖三会话锁、错误模式、成员/内容变化、账号失效、三处落库失败回滚、同步审计损坏、重启保护及原事实保持。
- 在首轮之后补入根身份变化拒绝和等待数据库行锁时取消的回归；完整整理 24 项检查已实际执行新增的 3 个包装并全部通过。
- 两张 v5 真实后端 390px 截图已检查，逐文件证据和确认入口可见；浏览器校验真实登录、CSRF、取消确认、刷新与 CSP。

## 完整提交门禁

| 检查 | 实际结果 | 耗时 |
| --- | --- | --- |
| fmt check | 通过，退出码 0 | 1.82 秒 |
| 完整 workspace/all-targets Clippy，`-D warnings` | 通过，退出码 0 | 223.68 秒 |
| 完整工作区测试 | 684 项成功、429 项忽略，11 组 doc-tests，退出码 0 | 645.99 秒 |
| 无 test-hooks 生产 lib/bin | 通过，退出码 0 | 58.85 秒 |
| 完整隔离整理处置 | 24 项成功、0 项忽略，退出码 0 | 229.84 秒 |
| 隔离浏览器会话 | 8 项成功、0 项忽略，退出码 0 | 5.09 秒 |
| 受影响隔离恢复 | 47 项成功、0 项忽略，退出码 0 | 351.08 秒 |

提交门禁和整合回归均使用同一源码指纹，真实退出码、用例计数和逐项命令保存在本批 `/tmp/vane-directory-contents-gates-results.json`。完整整理包含 v1–v5 及新增有无回执 v5 HTTP/浏览器；原记录、取消、claims、审计和无交接均保持。受影响隔离恢复覆盖现有本地意向、凭据日志、管理与整体准入，不包含需要新镜像的三密钥 Docker 演练。

## 证据与限制

领域日志 `/tmp/vane-directory-contents-domain-verified.log`，前端及首轮数据库日志 `/tmp/vane-directory-contents-console.log`、`/tmp/vane-directory-contents-pg.log`；最终门禁逐项保存在 `/tmp/vane-directory-contents-gates-*.log`。Cargo 串行、`CARGO_BUILD_JOBS=2`、locked/offline；PostgreSQL 场景使用独立 UUID 数据库和临时目录，上游为离线 Mock。

初期分组夹具未显式配置 filename pipeline，导致原计划未选择目标文件；补齐 `NamingInput::VideoStem` 后 92 项全部通过。测试重算摘要改用独立 blake3/serde，子模块还原入口收窄为 `pub(super)`。初期失败日志保留，不能计作验收成功。

首次完整工作区测试有 3 个 wiremock 用例因沙箱无法绑定本地端口而失败，日志为 `Operation not permitted`，记录在 `/tmp/vane-directory-contents-gates-workspace-sandbox.log`。使用已授权的本地监听权限重跑后，完整工作区 684 项通过；源码指纹未改变，前面的 fmt/Clippy 通过记录保留。最终本地链接/章节锚点和差异检查通过。

本功能批没有新增迁移，当时未执行 v5 的实际镜像备份种子和 Docker 恢复矩阵；后续已由[新固定候选](recovery-current-directory-contents-candidate-2026-12-10.md)补齐。通用恢复 verifier 在新增 PostgreSQL 包装中实际还原 v5，并拒绝原处置和同步审计一并损坏的证据。原固定镜像证据保持原版本范围。任意整体布局偏离、身份无法确认、Missing、消失目录子树、真实实例切换和性能/NAS 继续保留原未完成范围，本批完成不代表完整 R3 或整体产品验收。
