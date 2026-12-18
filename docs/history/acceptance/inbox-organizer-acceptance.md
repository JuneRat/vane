# KEEP 执行验收记录

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

2026-12-07。专用目录中两份获批样本的真实 KEEP、正则管道改名和固定 PATH_TRIGGER 同步已通过，样本已恢复原位置和名称；异常恢复及 Rust、PG18、前端门禁通过。具备限定小写 `.mp4` + KEEP 的受控上线条件。未部署新镜像、未迁移生产库、未开放正式云端执行；此前未提交修改继续保留。

| 要求 | 当前证据与结论 |
| --- | --- |
| 已授权目录和样本上的真实预演、勾选、建目录、单文件移动及正则管道改名 | 候选控制台编辑正则、试跑、真实预演和两项勾选通过；原预演只消费一次，2 mkdir + 2 move + 2 rename 全部 VERIFIED，6/6 步 COMPLETED。两个样本最终精确恢复 |
| 取消、崩溃恢复、重复启动、冲突停止及逐步审计，未知结果不重复写入 | core 状态机、写驱动与 PG18 执行器回归已通过；API 新增持久取消、重复预演消费保护、未知 move 回执核对，以及配额等待期间取消的零 HTTP 写用例。未知 mkdir ID 保持待人工核对 |
| 全部归档成功后 PATH_TRIGGER；部分失败/待核对不得触发 | 真实执行 4/6 步时 completion/request/run 均为零；6/6 完成后捕获两个请求，原固定 run 均 COMPLETED，仅生成两份 STRM。故障/取消/未知 mkdir 禁止交接、两种 App 重启窗口及并发边界通过离线 PG18 |
| Rust、PG18、前端门禁及文档一致 | 最新派发回归见下；Rust 445 项默认通过，PG18 管理台 121 项、同步 80 项、数据库 34 项，前端 16 项离线浏览器回归及 typecheck/lint/build 通过。0019–0022 仅用于独立临时库，写开关默认关闭 |
| 具体可审核的部署、迁移和写入开关方案 | [部署方案](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/inbox-organizer-deployment.md)给出候选、备份、0019–0022 迁移、默认关闭、取消/恢复及回退步骤；真实 KEEP 记录另经整库备份、隔离还原及候选只读校验，九张相关表逐值一致。部署/生产迁移/正式开放执行仍须分别授权 |

此前执行入口验证：完整管理台 PG18 回归 108 项通过；随后补充配额等待取消用例，并重新通过 14 项执行器回归，合计覆盖 109 个管理台用例。取消请求幂等落库；恢复只接受原 OPEN115 execution ID；已确认步骤不重做。当时默认 Workspace 测试 442 项通过 / 234 项按约定忽略；fmt、Clippy（-D warnings）与普通构建检查通过。日志为 `target/organizer-control-*.log` 。

前端 typecheck/lint/build 和完整 15 项离线 Playwright 通过。执行页另做 390px/1440px 浅深色布局检查，截图在 `target/web-console-review/organizer-execution-*.png`。构建仍有 app.js 超过 500 kB 的提示，未因此调整既有发布架构。

日志：`target/organizer-control-workspace-test.log`、`organizer-control-clippy.log`、`organizer-control-production-check.log`、`organizer-control-pg-full.log`、`organizer-control-pg-api-final.log`、`organizer-control-web-typecheck.log`、`organizer-control-web-lint.log`、`organizer-control-web-build.log`、`organizer-control-web-playwright-full.log`、`organizer-control-web-execution-layout.log`。临时 PG18 使用独立内存盘、回环端口和各测试的隔离数据库，未使用正式数据库。

本轮完成交接底座验证：默认 Workspace 445 项通过 / 240 项按规范忽略；fmt、Workspace Clippy（-D warnings）及无默认特性的普通构建通过。最终完整管理台 PG18 回归 112 项通过，其中 3 个新增交接用例验证最终事务失败整体回滚、原规则偏好/目录/任务绑定不可变、精确运行关联及审计保留。任务删除被交接引用时返回 409 task_sync_handoff_retained，PG18 RESTRICT 错误归入类型化外键错误。同步引擎 PG18 回归 80 项通过，覆盖固定 ID 崩溃恢复、重复受理不增序号、替代目录拒绝、其他暂停任务/停用/冷却等待，以及普通模式兼容性。

本轮日志：`target/organizer-handoff-fmt.log`、`organizer-handoff-clippy.log`、`organizer-handoff-workspace-test.log`、`organizer-handoff-check.log`、`organizer-handoff-pg-admin-full.log`、`organizer-handoff-pg-capture-final.log`、`organizer-handoff-pg-sync-full.log`。0022 不回填旧 COMPLETED，不自动认领同名目录或最近一次同路径运行。以上是离线仓储与同步入口的证据，不能证明后台派发或完整真实 KEEP 流程已经通过。

`target/organizer-handoff-evidence.json` 保存最终日志摘要、源码 SHA256、445/112/80 项测试汇总和未完成范围。独立 PG18 容器 `vane-organizer-handoff-pg-01a24b27` 使用内存盘和回环端口，已停止并自动删除；未改动正式服务、生产数据库或云端写入开关。

本轮完成可靠派发与状态页：默认 Workspace 445 项通过 / 249 项按规范忽略；fmt、Workspace Clippy（-D warnings）和普通构建通过。完整 PG18 管理台 121 项通过，其中新增 9 个派发用例含多个故障/恢复分支：实际循环回环 KEEP 执行、原同步运行关联与分页鉴权、受理未关联和关联未启动两种完整 App 重启窗口、并发及活 owner 等待、停用/忙/冷却/读取失败、额外/缺失/改名/指纹变化、替代目录/归档根移动、取消/未知 mkdir 禁止交接，以及退出窗口保留原运行。

完整同步 PG18 80 项通过，普通手动/调度不能隐式续跑未终结的固定请求（包括 force），避免绕过 NEEDS_REVIEW；原固定暂停运行不会被启动收敛当作多余运行丢弃。数据库 PG18 全部 34 项通过，包含迁移、锁、计数回填、历史保留和实际 SCRAM 密码正负控制。旧结构回填夹具改为直接建立原列，不在第 12 版结构上调用要求第 22 版结构的新仓储接口；没有修改旧迁移。

前端 typecheck/lint/build 和完整 16 项离线 Playwright 通过。执行页含同步结果的 390px/1440px 浅深色截图已检查，没有横向溢出；目录 ID 保持完整字符串，失败/待核对同步不会覆盖整理成功。两份 Compose 叠加文件验证同一候选镜像变量、默认 false/授权窗口 true 和媒体挂载保留，仅作配置核对，未部署。

最终日志为 `target/organizer-dispatch-fmt.log`、`organizer-dispatch-clippy.log`、`organizer-dispatch-workspace-test.log`、`organizer-dispatch-check.log`、`organizer-dispatch-pg-targeted.log`、`organizer-dispatch-pg-admin-full.log`、`organizer-dispatch-pg-sync-full.log`、`organizer-dispatch-pg-db-full.log`、`organizer-dispatch-web-typecheck.log`、`organizer-dispatch-web-lint.log`、`organizer-dispatch-web-build.log`、`organizer-dispatch-web-full.log`。`target/organizer-dispatch-evidence.json` 保存摘要、源码哈希和剩余范围；旧失败日志或第一次未完成的命令不作为最终通过证据。

独立临时 PG18 `vane-organizer-dispatch-pg-01a24b27` 使用回环 32844 和内存盘，管理台/同步/仓储分别用独立数据库。认证负向控制使用 SCRAM 合成角色，不使用真实账号或密码。测试后的容器清理状态见最终 evidence；正式服务只做镜像/挂载/Compose 路径读取，没有停机、迁移、替换镜像或云端执行。

本轮完成候选与备份恢复补强（2026-12-07）：`vane:organizer-keep-20261207-d31c039dd5f1` 为独立 arm64 镜像，使用冻结源码副本，保留完整 dirty revision 和输入摘要。备份清单按实际迁移版本记录七张整理表；`verify-restore` 验证领域记录、初始 checkpoint、连续修订/最新审计、完整完成请求及原固定运行绑定，不规范化未知状态或恢复派发。

四项最终候选镜像用例全部通过：0005/0013/0016/0018→最新迁移并重启、三种密钥的整库备份恢复、0018–0021 原结构只读恢复，以及六条非空执行的真实 pg_dump/restore。非空夹具保存未知 mkdir 无 ID、未知 move、持久取消、逐步审计、受理未关联的固定 run 和保留原 run 的 NEEDS_REVIEW；校验连续执行两次后全部原值不变。九种规则/预演/journal/审计/completion/request/原运行损坏或请求缺失均拒绝，七张整理表的计数负向验证通过。此前失败的负向配置夹具触发了数据库版本约束，已改为可入库的非法正则；最终证据只使用修正后的完整通过日志。

真实 Compose 受限角色演练通过：专属内部网络、临时媒体目录及测试卷，验证一次性 migrate、运行身份/密码边界、备份、保留卷重建、还原及再次授权启动。本轮 PG18 管理台 121 项、同步 80 项（19+59+2）、数据库 34 项（30+2+2）通过；两个临时回环 PG18 容器均已删除，合成密码的 SCRAM 正负控制有效。

最终源码再次通过 fmt、Workspace Clippy（-D warnings）、普通生产构建和 Workspace 默认测试（445 passed / 251 ignored）。80 个前端文件的摘要与此前完整 16 项离线 Playwright 验收一致，最终镜像构建内的前端 typecheck/lint/build 也通过；本轮没有前端行为修改。

当前部署另生成私有只读数据库/密钥备份，用原镜像隔离还原后，仅在无网络副本执行 0018→0022 候选迁移和受限运行身份的 verify-restore。18 张原业务表按完整旧列摘要与行数保持一致，迁移版本/校验和全部匹配。副本不启动 App 或 Token 刷新；这份真实旧库还原中的整理表为空，非空整理恢复由上述独立夹具证明。私有备份不含媒体目录、部署配置或 Token 恢复日志，正式上线恢复点仍按部署步骤重新建立。

最终证据见 `target/organizer-recovery-evidence.json`；日志包括 `organizer-recovery-image-drill-final.log`、`organizer-recovery-runtime-role-final.log`、`organizer-recovery-live-snapshot-drill.log` 和 `organizer-recovery-pg-*.log`。原服务仍使用原镜像，原授权 `/vane-organizer-test` 路径已通过现有管理 API 重新只读核对。没有生产迁移、替换服务镜像或新增云端写入。

本轮真实环境准备已通过（2026-12-07）：私有验收组合根复用当前候选的 App、执行 API 和嵌入控制台，使用独立 schema 22 PG18 与私有数据目录。仅复制 `115-june` 的密文凭据、固定身份、App ID 和配额状态；不继承生产任务、事件源、媒体服务器或卷。StorageDriver 守卫拒绝刷新、取链/正文下载、SHA1 搜索及 flat scan，凭据失效后停止；三项离线守卫检查证明到期与明确认证拒绝路径均不转发真实刷新或重派写入。当前运行中 refresh/denied 均为零。该环境是 macOS 上的私有验收程序，不是正式部署的 Linux 镜像。

两个小 MP4 的实时 ID、原名、父目录、大小和 SHA1 已重新核对。通过独立派发日志，在 `/vane-organizer-test` 新建互不包含的输入/归档子目录并只移动这两个样本，四次操作全部逐次核验。原 `MUKD-586-LTX` 中的主视频和其他杂项保持原值；两个新目录保留。专属同步任务只写私有受管 STRM 目录，关闭元数据下载、预热和通知。

控制台已编辑并保存正则管道，真实样本试跑和网盘预演均为 2 READY / 0 skipped，勾选两项；关闭写门禁时执行按钮禁用。原计划 ID `01a24cf3-0118-70c4-9c20-f764b9bcfd49`，摘要 `f81a3f9d2bc031a54164f7d6dfbad4619da59861c1aa0694a2fb13874cf73264`，目标为 `VANE-ACCEPT-A/vane-accept-a-keep.mp4` 与 `VANE-ACCEPT-B/vane-accept-b-keep.mp4`。

首次最终确认被浏览器自动审批拒绝：当时现有用户消息未明确覆盖这两个文件 ID 和原执行计划。取消确认并关闭隔离写窗口后，原计划与执行历史 API 核对 execution 为 null、历史为零；没有绕过审批。随后用户明确批准本机 `target/organizer-live-approval.md` 的具体执行及恢复范围，再通过控制台完成以下验收。准备与原预演证据在 `target/organizer-live-{readiness,preparation,scaffold,keep-dispatch}.json`，其中零执行状态是批准前的历史证据。

等待批准期间另做完整测试树只读核对：22 次目录列举覆盖当前 29 个条目，对照此前协议验收后的 27 个条目；除两个样本的父目录按准备移动更新外，其余 25 个原条目的 ID/父目录/名称/大小/SHA1 全部一致。新增项仅为两个准备目录，没有删除原条目。该对照不声称复原目录修改时间。最终守卫 refresh/denied 为零、写开关 false、原规则执行历史为空，证据 `target/organizer-live-full-tree-verification.json`。首次校验漏传执行历史 API 必需的 rule_id，已经按接口修正并完成最终全部核对；首次失败不作为通过证据。

## 获批后的完整真实验收（2026-12-07）

批准后发现原验收 PID 已退出；原独立 PG18 仍运行，schema 22、原预演及零执行边界完整。先保存私有整库备份，再恢复同一候选程序、原数据库和关闭的写开关。只有原生产 core 通过目录读取刷新凭据，token_version 13→14 的最新密文复制到隔离库；验收驱动始终拒绝真实刷新，未并发轮换账号。没有重建规则、预演或样本准备步骤。

控制台重新读取原计划并勾选两项，最终确认通过。原预演 `01a24cf3-0118-70c4-9c20-f764b9bcfd49` 和摘要 `f81a3f9d2bc031a54164f7d6dfbad4619da59861c1aa0694a2fb13874cf73264` 保持不变；唯一执行为 `01a24df2-0d9b-7187-a283-6ebb25b4f103`，环境 OPEN115，终态 COMPLETED、修订 19。审计完整包含修订 0–19；六步各只有一次 PENDING→IN_FLIGHT、一次回执保存和一次 VERIFIED，没有未知结果或重派。

| 文件 ID | 归档目录 ID | 正则管道输出 | 固定 PATH_TRIGGER 原运行 |
| --- | --- | --- | --- |
| `3572430398367466719` | `3578479975080133906`（VANE-ACCEPT-A） | `vane-accept-a-keep.mp4` | `01a24df4-4b5e-74a4-84be-8957e9c47363`，COMPLETED |
| `3572430398367466721` | `3578480523216946222`（VANE-ACCEPT-B） | `vane-accept-b-keep.mp4` | `01a24df4-4b60-74e9-9e55-7fa2d52c65c4`，COMPLETED |

每个请求 ID 等于其 sync run ID，绑定同一专属临时任务；两份媒体记录的 ID、大小、SHA1 与原样本一致。只在私有受管目录生成两份 `.strm`，关闭元数据下载、预热和通知；没有下载媒体正文。归档前后完整文件事实核验通过，控制台显示 6/6 完成及两个同步原运行完成。

归档核验后关闭 KEEP 窗口；按单独批准的恢复范围，将两个样本逐一改回原名并移回 `/vane-organizer-test/MUKD-586-LTX`（`3572430398711399653`），四步逐次记录派发和 VERIFIED，随后关闭恢复窗口。全树只读核对 24 个目录页、31 个条目：原 27 个条目的 ID/父 ID/名称/类型/大小/SHA1 全部一致，另 25 个未选条目保持不变；新增项仅为保留的四个测试目录。不声称复原目录修改时间。

本轮共 14 次获批云端写入：准备 4 次、KEEP 6 次、恢复 4 次。八份私有准备/恢复 journal 全部 VERIFIED；KEEP 六步以数据库逐步审计核对。异常取消、崩溃、冲突和丢回执使用确定性的 Mock + PG18 故障注入验证，不扩大这两份真实样本的授权操作范围。

真实完成记录的整库备份在新的隔离数据库还原，候选镜像 `verify-restore` 成功；规则、预演、执行、checkpoint、controls、completion、request、sync_runs 和 media_files 共九张表的完整值摘要保持一致，校验不改状态或派发。还原副本没有启动 App，校验后移除。随后在写开关关闭时重启原验收 App，覆盖启动检查及下一次 30 秒定时派发：同一执行和同步终态、九张表的完整值均不变，上游调用为零；没有创建新的 execution/request/run 或重复写入。证据分别为本机 `target/organizer-live-approved-{archive,restoration,final-tree,backup-drill,terminal-restart}.json` 与 `organizer-live-approved-verify-restore.log`；最终收尾证据见 `target/organizer-live-approved-evidence.json`。

收尾已停止本次原生验收进程并移除带专属测试标签的临时 PG18；真实整库归档、私有主密钥、操作 journal 和两份 STRM 保留在仓库外的 `0700` 私有目录，敏感文件为 `0600`。生产原镜像和 schema 18 保持不变，云端测试目录及全部原条目保留。清理证据为 `target/organizer-live-approved-cleanup.json`。

下一阶段为受控上线：按[部署方案](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/inbox-organizer-deployment.md)单独批准正式部署、生产迁移及指定批次写窗口。此次真实验收通过不扩展到字幕、其他扩展名、批量接口、删除或正式媒体库。

### 取消派发回归的确定性边界（2026-12-07）

旧配额取消用例依赖 `list_qps=5` 的短暂时间窗口，在慢速 CI 中可能先完成首个写入再观察到取消。测试改为 `test-hooks` 专用的逐预留准入屏障：实际配额准入完成后、最终取消读取与任何 HTTP 写入前暂停，确认 IN_FLIGHT 且 provider 调用为零，持久化取消后放行；断言 CANCELLED、步骤恢复 PENDING、provider 调用仍为零。普通生产构建不包含该屏障。该用例验证准入后/发送前的最后一次取消检查，不将墙钟等待当成并发同步。
