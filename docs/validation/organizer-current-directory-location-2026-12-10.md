# 未知 mkdir 受检当前位置核验验证

日期：2026-12-10。基线 `4f4102df1de4bb6578b9d85fade9ef5be85c0a2f`，本子批源码指纹 `97d3f2e25842529f3a4dee75557fc1ba04a82dc9982dd71d039eee3cb4b88e88`。完整源码门禁已通过，本增量已纳入 `806a241` 新固定镜像并完成[实际恢复矩阵](recovery-current-directory-location-candidate-2026-12-10.md)；旧 `4fc0bfd` 镜像仍只包含目录当前名称模式，其结果不能作为本增量的验收。

## 功能与保护范围

独立 `current_directory_location`/v4 仅接受 RUNNING/NEEDS_REVIEW 中恰好一个 IN_FLIGHT mkdir，目录身份来自原回执或无回执时管理员明确 ID。`ReviewSubject` 的私有位置权限由原受检 journal 派生，只接受原完整扫描父范围或 VERIFIED 创建目录；不由归档 baseline、新观察或请求扩展权限。扫描先在已许可父列表核对候选 ID/type/size/SHA1，再读取空内容，未遍历归档子树保持未读。

候选仅 parent/name 可变，目录 mtime 不绑定稳定身份；其他对象、父目录身份、VERIFIED 前缀和完整世界保持。v4 还原重建原世界并重新核验权限和身份，重算摘要不能接受跨范围伪造。v1–v3 格式、摘要和现有资格保持；v3 继续原父目录，v2 继续仅文件。

确认只保存独立处置、revision+1 与审计，原 journal/hash、未知回执、取消、claims 和冻结范围保持，无网盘写、完成或交接。终态同模式/身份/确认零上游读取，v3/v4 即使同位置也不能互换确认。

## 已执行检查

- organizer 单元 86 项通过，包括新增领域 4、完整扫描 2 项及扩展的应用服务回归。
- 前端 typecheck/lint/build 全部退出 0；完整离线浏览器 39 项通过、无跳过。
- 目录模式隔离 PostgreSQL 3 项包装通过、退出码 0；内部覆盖 v3/v4、有无回执和真实 HTTP/PG 浏览器四套场景。
- HTTP 覆盖同位置模式确认不互换、位置变化需重验、三会话锁、账号/根变化、三处落库失败回滚、取消持行锁、终态错模式/身份/hash、重启禁止恢复及原事实保持。浏览器覆盖真实登录/CSRF、取消确认、刷新、390px 和 CSP，四张新增模式截图已检查。

## 完整提交门禁

| 检查 | 实际结果 | 耗时 |
| --- | --- | --- |
| fmt check | 通过，退出码 0 | 1.81 秒 |
| 完整 workspace/all-targets Clippy，`-D warnings` | 通过，退出码 0 | 194.13 秒 |
| 完整工作区测试 | 678 项成功、426 项忽略，11 组 doc-tests，退出码 0 | 1085.74 秒 |
| 无 test-hooks 生产 lib/bin | 通过，退出码 0 | 48.35 秒 |
| 完整隔离整理处置 | 21 项成功、0 项忽略，退出码 0 | 213.14 秒 |
| 隔离浏览器会话 | 8 项成功、0 项忽略，退出码 0 | 5.29 秒 |
| 受影响隔离恢复 | 47 项成功、0 项忽略，退出码 0 | 355.62 秒 |

部署 Python 72 项成功、1 项镜像环境条件跳过；同一新固定候选的实际 Compose 1 项通过且无跳过。完整整理包含目录模式 3 包装（v3/v4、有无回执）和原文件/原布局回归；共享账号行锁回归覆盖四模式。

实际备份夹具已扩展为 16 executions / 10 dispositions，保持 v1/v2/v3，并加入有无回执 v4、受检/VERIFIED 父目录、保留原日志和同步审计的跨范围重算摘要拒绝；33 类持久损坏和 10 表计数伪造已通过同一固定镜像实际执行。

## 证据与限制

本批日志：`/tmp/vane-directory-location-domain.log`、`/tmp/vane-directory-location-pg-final.log`、`/tmp/vane-directory-location-console.log`、`/tmp/vane-directory-location-web-typecheck.log`、`/tmp/vane-directory-location-web-lint.log`、`/tmp/vane-directory-location-web-build.log`、`/tmp/vane-directory-location-gates-results.json`、`/tmp/vane-directory-location-deployment.log`。Cargo 使用 `CARGO_BUILD_JOBS=2` 串行、locked/offline；每个 PostgreSQL 场景使用独立 UUID 数据库与临时目录，上游为离线 Mock。

初次扫描阴性夹具未保留待检候选页，导致“未读取”断言失败；修正后 86 项完整通过。初次 HTTP 包装在 v4 处置后仍从原父列表查找候选，导致测试断言为空；按 v3/v4 各自观察父目录核对后，完整 3 包装通过。一次 sandbox 浏览器启动受 macOS MachPort 权限限制，使用已授权运行权限重跑后 39 项通过。这些失败均保留原日志，不计作产品验收成功。

真实 RC8、Jellyfin、媒体盘、网盘写入和真实切换未操作。非空候选、任意新增父目录、整体布局偏离、无法确认身份、Missing 协议、消失目录子树及性能/NAS 保持原未完成范围。本批完成不代表完整 R3 或整体产品验收。
