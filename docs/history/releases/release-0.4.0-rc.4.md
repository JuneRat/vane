# Vane v0.4.0-rc.4

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

2026-12-07：发布候选，正式 0.4 封板仍待完整真机与容量验收。用户已授权提交、本机升级、GHCR 镜像推送及 GitHub Release 发布。

## 交付范围

- 收件箱整理支持可编辑的顺序正则改名管道、逐条原因与不可变预演。
- 真实执行首版限小写 `.mp4` + KEEP，包含目录隔离、计划消费、防重复执行、逐步回执与核验、持久取消和连续审计。
- 归档完成捕获 PATH_TRIGGER 意向，始终绑定原请求和原同步运行；暂停、冷却和崩溃恢复保持同一运行。
- 控制台提供规则、预演、执行、审计、取消/恢复和同步交接查询；迁移 0019–0022 及七张整理表纳入备份与只读恢复验证。
- 包含管理台与存储中心重构、日常策略、可撤销浏览器会话及未保存规则试跑。
- 继承 RC3 的创建向导意外提交修复及目录 ID 可访问名称修复。

## 验证与使用限制

两份明确批准样本的真实 KEEP、原运行同步、恢复原位和关闭开关后重启验证已通过，详细批次身份见 [整理验收](../acceptance/inbox-organizer-acceptance.md)。该历史实测不代替本版本镜像与发布门禁。

RC4 修复整理测试夹具的配置刷新与终态读取竞态：通过测试环境和正式配置重载更新写开关，验证路由刷新后开关保持原值；确认工作器退出后再读取执行记录。生产状态机和 SQL 迁移与 RC3 相同。旧夹具在显式刷新下确定性失败；修复后 26 项专项回归通过，另以四线程连续三轮运行共 78 项通过。修复提交 `fdddbe1` 已通过 fmt、Clippy `-D warnings`、默认 Rust 445 passed / 251 ignored、前端 typecheck/lint/build、17 项离线浏览器回归及部署工具检查。RC4 版本更新后再次通过同一整套基础门禁；默认 Rust 445 项通过/251 项按约定忽略，前端 17 项回归通过，113 条本地文档链接有效。两个架构、完整 PG18 和发布获取仍须核对本版最终运行。

[RC1](release-0.4.0-rc.1.md)、[RC2](release-0.4.0-rc.2.md) 和 [RC3](release-0.4.0-rc.3.md) 均保留标签及远端失败证据，未发布对应版本镜像或 Release。不得用失败候选的部分通过记录代替 RC4 发布结果。

生产整理写入默认关闭，本次升级硬性设置 `VANE_ORGANIZER_WRITE_ENABLED=false`。开放写入仍需具体账号、源/目标及文件批次授权。Intel NAS 真机、规模/长稳、完整播放器版本矩阵、手机扫码串联及云下载写操作仍待测；本次 RC 发布不将这些项目标为通过。iPad 浏览器/VidHub 基础播放反馈仅适用于此前 `fa12521` 部署。

## 发布与升级

标签 `v0.4.0-rc.4` 必须精确匹配 Cargo/Web 版本。Images 工作流仅在全部门禁通过后，合并已测试的 `linux/amd64` 和 `linux/arm64` 镜像，发布 `ghcr.io/junerat/vane:v0.4.0-rc.4`，附上固定 manifest digest 的部署包、`image.json` 与 `SHA256SUMS`。

本机保留原卷和共享 Jellyfin 媒体路径：建立完整私有恢复点并隔离还原验证，停服务保存最终快照，核对迁移并使用同一候选启动；验证健康、旧记录、管理台资源、代理及写开关关闭。RC3 → RC4 保持 22 个迁移。回退须使用经过验证的旧库与匹配密钥，不直接将旧程序连接到不匹配的库。具体步骤见 [整理部署](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/inbox-organizer-deployment.md) 与 [升级说明](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/upgrade-0.4.md)。

最终提交、镜像 digest、门禁运行、部署包校验和及本机结果在完成后追加；包内 `RELEASE.json` 与 `image.json` 是该发布包的身份记录。

## RC4 验证与发布阻塞（2026-12-07）

标签 revision 为 `c16af369b3ddf0fad0588cf84f73cef45dc46428`。本地镜像的版本与 revision 已核对，251 项 PG18 回归（249 项适用门禁及专用集群 2 项）、实际 Compose 恢复及生产库的隔离还原通过；本机服务仍为 RC3，未部署 RC4。

Images `47751819765` 的双架构构建、版本与恢复演练、前端、部署工具和完整 PostgreSQL/浏览器关卡通过，但默认 Rust 的 `forced_shutdown_at_first_cas_or_backoff_recovers_without_refreshing_again` 在重开恢复日志时返回 Storage，publish 被跳过。相同提交的主分支 CI `47751819582` 默认 Rust 检查通过；本地 macOS 连续 80 轮未复现，Linux 下重复运行已复现。隔离脱敏诊断确认是重开时 flock 返回 EAGAIN，旧日志所有者已经释放。后续修复与回归单独记录，不重试掩盖此问题；RC4 标签和失败证据保留。

锁修复已用保留重复描述符的确定性用例验证：旧实现重开失败，最后一个日志所有者显式解锁后通过；仍存活的工作器保持排他，新所有者取得锁后关闭旧副本也不能解除新锁。Linux 清理诊断包缓存后重编译，三项日志单测和完整 Token 测试二进制连续 100 轮通过（每轮 27 项）；一次复用旧诊断二进制的中间运行不计入验证。完整 fmt、Clippy `-D warnings`、默认 Rust 446 passed / 251 ignored、前端 17 项回归及部署工具检查通过。最终 Linux 证据为 `target/release-token-lock-linux-fresh.log`；主分支 RC4 CI 全部通过不能替代 Images 失败门禁，后续使用新候选发布。
