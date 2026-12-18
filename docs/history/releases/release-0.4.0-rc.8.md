# Vane v0.4.0-rc.8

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

RC8 将六项预热测试隔离到独立数据库，避免同库兄弟 App 的启动恢复/调度再次占用当前任务锁。整理取消测试使用仅 `test-hooks` 构建存在的逐预留屏障，明确停在配额准入之后、最终取消检查及 HTTP 发送之前；持久化取消后放行，验证 CANCELLED、PENDING 和零次 provider 写调用。30 轮确定性取消回归通过，普通生产构建不包含屏障。

继承 RC7 的共享 `wait_runs` 完成边界：同时等待同步审计终态和任务锁释放。修正提交 `db28b0d` 已通过 fmt、Clippy、默认 Rust 446 passed / 251 ignored、前端 17 项、部署工具和无测试特性的生产库检查；修正后的完整本地 PG18 主回归 249 项通过；RC8 版本更新后的基础门禁同样通过（默认 Rust 446 / 251 ignored、前端 17）。Linux CI 和最终镜像结果另列。

继承 RC6 的启动对账测试并行观察修复：本次对账跳过忙锁返回后，终态断言先有界等待任务 owner 提交并解锁；隔离 PostgreSQL 18 双线程连续 50 轮（100 项）通过。两项修正都只影响测试，不重试写接口、不修改生产锁契约或迁移。

继承 RC5 的 Token 恢复日志所有权释放修复（`f988b50`）：最后一个日志所有者显式解锁，短暂保留的描述符副本不再延长旧排他锁。确定性回归验证剩余工作器保持排他、新所有者取锁后关闭旧副本不解除新锁；Linux 清洁重建后三项日志单测及完整 Token 测试连续 100 轮通过（每轮 27 项）。继承 RC4 对整理夹具配置刷新与终态读取竞态的修复，SQL 迁移保持 0022。

[RC1](release-0.4.0-rc.1.md)、[RC2](release-0.4.0-rc.2.md)、[RC3](release-0.4.0-rc.3.md)、[RC4](release-0.4.0-rc.4.md)、[RC5](release-0.4.0-rc.5.md)、[RC6](release-0.4.0-rc.6.md) 和 [RC7](release-0.4.0-rc.7.md) 均保留标签与失败/取消证据，未发布对应版本镜像或 Release。RC5、RC6 在本地门禁失败后主动取消 Images；RC7 本地门禁及升级通过，但两个远程 PG18 工作流分别暴露上述测试隔离/时序问题，publish 自动跳过。旧候选的部分通过记录不代替 RC8 发布结果。

生产整理写入默认关闭，本次升级硬性设置 `VANE_ORGANIZER_WRITE_ENABLED=false`。开放写入仍需具体账号、源/目标及文件批次授权。Intel NAS 真机、规模/长稳、完整播放器版本矩阵、手机扫码串联及云下载写操作仍待测；本次 RC 发布不将这些项目标为通过。iPad 浏览器/VidHub 基础播放反馈仅适用于此前 `fa12521` 部署。

## 发布与升级

标签 `v0.4.0-rc.8` 必须精确匹配 Cargo/Web 版本。Images 工作流仅在全部门禁通过后，合并已测试的 `linux/amd64` 和 `linux/arm64` 镜像，发布 `ghcr.io/junerat/vane:v0.4.0-rc.8`，附上固定 manifest digest 的部署包、`image.json` 与 `SHA256SUMS`。

本机保留原卷和共享 Jellyfin 媒体路径：建立完整私有恢复点并隔离还原验证，停服务保存最终快照，核对迁移并使用同一候选启动；验证健康、旧记录、管理台资源、代理及写开关关闭。RC7 → RC8 保持 22 个迁移。回退须使用经过验证的旧库与匹配密钥，不直接将旧程序连接到不匹配的库。具体步骤见 [整理部署](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/inbox-organizer-deployment.md) 与 [升级说明](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/upgrade-0.4.md)。

包内 `RELEASE.json` 与 `image.json` 是发布包的身份记录；最终结果如下。

## 最终发布与本机升级结果（2026-12-07）

| 项目 | 已验证结果 |
| --- | --- |
| 发布标签 | `v0.4.0-rc.8`（GitHub prerelease） |
| 精确源码 | `d8da57abd8431a0388d97f3453557622f3af5299` |
| 后续纯测试修正 CI | [47769134702](https://github.com/JuneRat/vane/actions/runs/47769134702)，全部成功 |
| Images | [47765429427](https://github.com/JuneRat/vane/actions/runs/47765429427)，全部成功 |
| 公开固定镜像 | `ghcr.io/junerat/vane@sha256:5269df733c35a68c92084eae5a3993b512971fb0bb08d76c5e206efbf9c5a949` |
| 平台 | `linux/amd64`、`linux/arm64`，清单恰含两平台 |
| 部署归档 SHA-256 | `b81317a1df579ea396d816f94d66135c3bf3ef2f27c5d4f1a440422a2324fa4b` |
| 本机独立构建镜像 | `vane:0.4.0-rc.8` / `sha256:a80bf872e346fa30a1bd9474556169253140a822b538eb1d4a11c3ba1a27fb6a` |

RC8 标签对应提交的独立主分支 CI `47765429047` 因每秒 Cron 断言与查询返回时钟比较而失败；Images 同一源码的全部必需门禁通过并正常发布。后续提交 `eeec0b0` 只将测试时间基线改为设置请求开始时刻，本地专项连续 30 轮通过；生产代码及发布镜像保持标签身份。上表单列修正后的 CI，不覆盖原失败记录。

GitHub [Release](https://github.com/JuneRat/vane/releases/tag/v0.4.0-rc.8) 已发布 `vane-deploy.tar.gz`、`image.json` 和 `SHA256SUMS`。归档校验和、包内 `RELEASE.json`、源码 revision、平台和镜像 digest 一致；两套 Compose 中 vane/migrate 默认指向同一 digest，保留 `VANE_IMAGE` 显式覆盖入口，且不含源码构建；使用空环境渲染两套 Compose 后已核对默认镜像身份。三份资产均完成匿名下载并逐字节比对。包内发布页保留打标签时的准备状态，最终证据以本节、Release 元数据与三份发布资产为准。

最终版本本地基础门禁：fmt、Clippy `-D warnings`、默认 Rust 446 passed / 251 ignored、前端 17 项、DAG 与部署工具通过。隔离 PG18 主回归 249 项、专用运行身份/恢复快照 2 项全部通过，含真实后端浏览器与四项镜像恢复测试；真实 Compose 受限身份/保留卷重建/恢复演练通过。远程复用门禁及两原生架构镜像的版本和恢复演练均通过，publish 只使用这些已测镜像。

匿名 Registry 请求逐个核验 manifest/config 及全部镜像层的 SHA-256 和长度：amd64 44,458,321 字节、arm64 44,710,431 字节（各含 config）。另用空临时 Docker 凭据配置分别拉取两平台并运行 `version`，均返回 `vane 0.4.0-rc.8 (d8da57abd8431a0388d97f3453557622f3af5299)`。完整层验证不依赖 Docker 缓存。

本机 RC7 → RC8 升级完成：停机前后均建立私有恢复点，原/新镜像隔离还原成功，最终数据库、数据卷与媒体卷快照摘要已复核。保留既有数据卷和 Jellyfin 共享媒体路径；22 个迁移校验和一致、升级前旧记录摘要不变。健康与内嵌版本正确，既有管理 API 正常，管理台三份静态资源与标签内构建结果一致，Jellyfin 代理公开元数据返回 200。

`VANE_ORGANIZER_WRITE_ENABLED=false` 显式保持，恢复接口返回 `409 organizer_write_disabled`；跨完整派发周期观察七张整理表不变。本机保留 `vane:rollback-pre-0.4.0-rc.8` 及匹配的私有库、配置、密钥和卷快照，未将秘密或备份归档提交。此次没有执行新的云端文件写操作。上述本机镜像与远程镜像分别记录构建身份，不能混用镜像 ID 与 manifest digest。

发布与本机升级已完成；NAS 真机、容量/长稳、完整播放器矩阵、手机扫码与云下载写入继续待验收，正式 `v0.4.0` 仍未封板。
