# 收件箱整理部署与恢复方案

2026-12-07：候选执行 API、持久取消/审计、控制台和可靠 PATH_TRIGGER 工作器已接通；Rust、PG18、前端、备份恢复及两份指定样本的完整真实 KEEP/同步交接验收通过，样本已恢复。限定小写 `.mp4` + KEEP 的首版已完成 RC8 发布及本机升级，实施结果见 [RC8 发布记录](history/releases/release-0.4.0-rc.8.md)。该批次记录的生产云端整理写入保持关闭；历史授权与验收只适用于原批次。

RC8 之后的[格式扩展](inbox-organizer-formats.md)仍为本地增量：新日志 version 2 允许预演识别的所有视频格式、字幕与多视频目录，未进入上述发布资产。本部署记录中的首版范围仍指 RC8；扩展版本上线前须完成匹配镜像的升级/恢复检查，不设置逐种视频格式实测门槛；具体真实文件写入仍需授权。产生 version 2 日志后，RC8 不能直接读取该数据库，回退须恢复匹配的旧备份。

## 部署前可审核清单

本页既有 0019–0022 操作和验证属于旧整理批次。R2 本地增量（0024）的统一交接、持久占用和节点授权见[新契约](library-requests.md#整理完成交接r2)与[节点授权](proxy-grants.md)，不能把下述历史结果视为 R2 部署验收。

记录候选 Git revision 与完整未提交 diff，保留现有修改；构建可追溯的候选镜像及前端产物，不覆盖当前运行镜像。保存当前服务版本、compose、挂载、配置覆盖、数据库迁移列表及健康状态，记录回退镜像。确认 PG18 和 uuidv7，待应用迁移为 0019 规则/预演、0020 执行日志、0021 执行控制/审计、0022 完成同步交接及固定同步目标 ID。0022 的仓储、固定同步入口、后台派发及界面交接状态已实现；必须依据最终全套门禁和真实 KEEP 证据决定上线，不能仅凭接口存在正式上线。

使用现有备份流程保存数据库、数据目录、主密钥和 Token 恢复日志；备份须在独立 PG18 中还原并检查账号、任务、整理预演/执行记录可读。不得在生产库上演练 DROP/restore。主密钥、Admin Token、数据库连接串不进入仓库或验收报告。

新备份清单按 0019–0022 的实际版本计数全部七张整理表。候选 `verify-restore` 只读验证规则、预演、journal、审计完整性、完成请求及原同步运行绑定；未知写入、取消标志、PENDING/NEEDS_REVIEW 和固定 run ID 保持原值。验证成功只证明恢复数据可读且绑定一致，实际云端效果仍须按 ID/父 ID/名称/大小/SHA1 重新观察；它不迁移、不自动恢复或重派。非空整理备份及旧结构只读验证的镜像用例见[候选镜像自动验收](upgrade-0.4.md#候选镜像自动验收)。

当前版本还需在 Web 收件箱页面开启全局整理写入，详见[定时检查与自动归档](inbox-organizer.md#定时检查与自动归档)。

候选配置明确写入 `organizer_write_enabled = false`，环境变量覆盖须核对 `VANE_ORGANIZER_WRITE_ENABLED=false`。TOML 修改可 SIGHUP 重载，Docker 环境变量修改须重建进程。写入默认关闭时，规则、预演、执行记录与取消仍可用，execute/resume 返回 409 organizer_write_disabled。

## 获得部署与迁移授权后的步骤

1. 停止接收新的后台工作，等待现有同步/整理工作退出，保留所有审计和 Token 恢复日志。
2. 按备份流程生成升级前恢复点。仅在明确授权的生产数据库上执行候选版本的内嵌迁移；组合根启动会应用迁移，不把首次启动误当成只读健康检查。
3. 启动候选镜像，保持整理写开关 false。核对健康、监听、代理快照修订和既有任务；确认迁移列表与候选一致，没有丢失旧数据。
4. 在关闭状态验证新执行接口拒绝写入，控制台正确显示门禁，历史状态与 audit 可读。
5. 独立获得云端执行授权后，核对具体账号、互不包含的源/目标目录、文件 ID 清单与批次上限。只消费当前完整预演中人工确认的支持项，首版限小写 .mp4 + KEEP。
6. 开关打开仅持续授权的测试窗口；执行完成或停止后关闭，核对每步事实、源残留、目标结果与审计。完成后同步验收通过以前不得宣告上线成功。

授权范围不自动继承扩大：专用测试根 `/vane-organizer-test` 及两个已确认小 MP4 的授权不包括大主视频、正式媒体库、上传、下载或删除。`/vane-e2e` 是同步根，不能作为整理收件箱。真实执行前须重新读取位置和元数据；不要依赖历史 ID/路径快照直接派发。

2026-12-07 的私有真实验收已完成：复用候选 App/API/控制台，独立 schema 22、私有密钥/数据目录及禁止刷新/下载的驱动守卫。具体计划获得用户明确批准后，原预演只消费一次，六步归档核验及两个固定 PATH_TRIGGER 原运行均完成；只生成两份私有 STRM。两个样本已精确恢复，写窗口关闭，原 27 个测试条目全部保留，四个新建测试目录保留。真实完成记录的备份还原及候选只读校验通过，详见[验收记录](history/acceptance/inbox-organizer-acceptance.md#获批后的完整真实验收2026-12-07)。该私有原生环境不是正式 Linux 运行实例，原生产服务和数据库未升级。

## 本机部署的具体候选操作

以下 `fa12521` 与独立 dirty 镜像记录属于升级前的历史准备批次。本机现已完成 RC7 → RC8 升级、迁移保持 0022，整理写开关保持 false；恢复点、既有记录、管理 API、控制台及代理检查通过，最终本机身份见发布记录。

2026-12-07 升级前只读核对：Compose 项目 `vane`，工作目录 `/Users/sun/Code/vane`，使用根 `docker-compose.yml` 和本机 `docker-compose.override.yml`。当前服务 `vane-vane-1` 使用 `vane:local`，实际镜像 ID `sha256:78b84c8acf7d7acabaa890d68b28456666910ef84ba9cf6bd3b9d738c31fc5de`，镜像来源 revision `fa12521369ada11c3e04c46edd9a37603b0bb55d`。应用挂载为 `vane_vane-data:/data` 与 `vane_local-media:/media`，本机 Jellyfin 已共享该媒体卷。执行前重新核对，不依赖此快照认定当前服务未变化。

已提供两份独立叠加文件：[默认关闭的候选部署](examples/inbox-organizer-release.compose.yml)统一指定 vane/migrate 的同一候选镜像，并硬性设置写开关 false；[授权写入窗口](examples/inbox-organizer-write-window.compose.yml)单独打开写开关。保留本机覆盖文件和全部卷，只替换指定服务镜像；候选镜像使用独立标签，禁止构建覆盖 `vane:local`。以下命令说明保留既有卷的升级方式；前期独立镜像和还原演练是历史证据，实际 RC8 部署身份以 [发布记录](history/releases/release-0.4.0-rc.8.md) 为准。

2026-12-07 已构建独立候选 `vane:organizer-keep-20261207-d31c039dd5f1`（arm64），内嵌 `e96851a6c50595b99dba8fcfb74eec470f76d20a-dirty`；构建输入 SHA256 为 `d31c039dd5f169b6fd1ad06b401025df82dfd2d7061f29eb6060d159aa5fc527`，来自冻结源码副本，不能只按 HEAD 认定内容。四项隔离镜像验收和真实 Compose 受限角色/保留卷/还原演练通过，详见[验收进度](history/acceptance/inbox-organizer-acceptance.md)。

当前部署的私有数据库/密钥备份已用原镜像隔离还原，再仅对无网络副本执行 0018→0022 候选迁移。18 张原业务表按行数及完整旧列摘要核对，原记录保持一致；全部迁移校验和及受限运行身份的只读恢复校验通过。这个副本没有运行 App、调度器或 Token 刷新；当时生产仍为原镜像和 18 个迁移。私有备份路径和归档摘要保存在 `target/organizer-recovery-live-snapshot-drill.json`，密钥只在私有备份目录，未写入报告或源码。正式上线前还须按部署步骤建立包含配置、媒体目录和 Token 恢复日志的完整恢复点。

准备候选镜像时，保存 Git HEAD、完整未提交 diff 和构建输入摘要。将下列变量替换为最终审查的镜像引用和 revision（脏树注明 dirty）；不凭 HEAD 代表未提交文件内容：

```sh
export VANE_ORGANIZER_CANDIDATE_IMAGE='vane:organizer-keep-20261207-REPLACE_WITH_SOURCE_HASH'
docker build --build-arg VANE_BUILD_REVISION='REPLACE_WITH_VERIFIED_REVISION-dirty' --tag "$VANE_ORGANIZER_CANDIDATE_IMAGE" .
```

按现有版本的备份工具执行 `python3 deploy/backup.py create <私有备份父目录>`，用原部署镜像执行 `python3 deploy/backup.py drill --image <原镜像引用> <备份目录>` 验证还原。`verify-restore` 只读验证，不迁移；必须另在隔离副本上用候选的 `vane migrate` 演练 0019–0022，随后以运行身份校验，见[开发线升级顺序](upgrade-0.4.md#执行顺序)。当前追加迁移没有自动降级脚本。

在已授权的正式迁移和部署中，先等现有工作安全退出并建立恢复点，再使用同一候选镜像：

```sh
export VANE_ORGANIZER_CANDIDATE_IMAGE='vane:0.4.0-rc.8'
docker compose -f docker-compose.yml -f docker-compose.override.yml stop vane
docker compose -f docker-compose.yml -f docker-compose.override.yml -f docs/examples/inbox-organizer-release.compose.yml run --rm --no-deps migrate
docker compose -f docker-compose.yml -f docker-compose.override.yml -f docs/examples/inbox-organizer-release.compose.yml up -d --no-build --no-deps vane
```

一次性 migrate 使用维护身份，执行追加迁移和 runtime_role 授权；常驻 vane 使用既有运行身份。失败时保持服务停止并核对日志/备份，不跳过校验和或删除迁移记录。成功后核对健康、实际 revision、0019–0022 的成功标记与校验和、既有任务和代理链路；关闭状态下 execute/resume 必须返回 organizer_write_disabled。此步骤不启动整理写入。

只有另行明确批准账号、源/目标、文件 ID 与批次上限之后，才追加写窗口文件重建应用：

```sh
docker compose -f docker-compose.yml -f docker-compose.override.yml -f docs/examples/inbox-organizer-release.compose.yml -f docs/examples/inbox-organizer-write-window.compose.yml up -d --no-build --no-deps vane
```

窗口结束时先取消/等待整理当前安全步，再不带写窗口文件执行默认关闭的 up 命令，确认执行接口已拒绝写入。环境变量门禁需要重建进程；不要误用 restart 期望更新容器环境。归档完成的 PATH_TRIGGER 可继续正常同步，若需停止全部后台准入还须停用对应任务或停止进程。所有窗口内必须保留原 execution/request/run ID 和逐步审计，不扩大到生产文件、大主视频或删除。

## 取消与崩溃恢复

正常停止优先请求 `/api/v1/organizer/executions/{id}/cancel`，请求体 `{}`，随后轮询原执行记录。取消持久化；进行中的写入仍先保存回执并完整核验。强杀或请求超时可能留下 RUNNING/IN_FLIGHT，不能据此认为未写入。

重启不自动继续整理。关闭写开关，读取原执行、原预演和分页 audit，核对目录、规则和账号是否一致。必要的恢复须显式开放开关并 POST 同一 execution ID 的 `/resume`，请求体 `{}`。单文件 move/rename 只在完整效果精确匹配后推进 VERIFIED；未知 mkdir 没有 ID 回执时停 NEEDS_REVIEW，不认领同名目录、不新建第二个目录。未知结果仍未证实时保留日志和样本，等待人工核对。

429 使用共享 SyncBreaker 冷却；显式恢复先核对完整世界，再继续明确拒绝的步骤。规则修改、目录移动、自动改名或新条目造成偏差均停止；不要改数据库状态、删除执行记录或重建预演来绕过未知派发。

0022 仅为新完成的执行记录捕获同步意向；旧 COMPLETED 没有当时规则偏好的完整凭据，不回填或自动补扫。同步请求以自身 UUID 固定 sync run ID，归档目录 ID、任务根与相对路径保持不变。PENDING 遇停用/忙/冷却须等待，不 force、不消费其他暂停运行；NEEDS_REVIEW 保留原绑定待核对，不自动扩大为 FULL。ACCEPTED 只证明已关联原同步运行，是否实际入库成功仍须查该运行的终态。派发器自动找回未终结的 ACCEPTED，完整 App 重启后同请求只恢复原 run ID，不增加运行序号。等待退避 30 秒；活 owner、停用与冷却不占用其他暂停请求。NEEDS_REVIEW 可保留原 run ID，并停止自动派发；普通同步和 force 均不得隐式续跑此未终结固定请求。

`GET /api/v1/organizer/executions/{id}/sync?after_step=-1&limit=50` 分页读取捕获偏好、目录/任务和原同步运行状态。人工核对时保留 request/completion/journal/run，不直接改表或新建运行绕过。若决定停止已关联的同步运行，使用现有 `POST /api/v1/sync-runs/{run_id}/cancel`，轮询该原运行到 CANCELLED；取消接口和启动收敛会在任务锁下结算无 owner 的暂停/运行记录。交接本身仍保留 NEEDS_REVIEW，核对与后续处置不得冒充一次原交接成功。整库备份须覆盖两个同步交接表及 sync_runs 新列。

## 回退边界

先关闭整理写开关，停用捕获绑定的同步任务以停止后续同步准入，并取消已关联原同步运行；等待当前安全步和终态落库。关闭整理写开关不停止已完成归档的同步交接，不能将这一个开关当作全部后台工作的停止开关。程序回退不撤销已经完成的云端移动/改名；云端恢复必须逐文件核对 ID/父 ID/名称/大小/SHA1，并单独确认恢复操作授权。

默认保留追加迁移与整理日志，旧程序能否启动必须在恢复副本核对其迁移兼容行为，不能直接假设向后兼容。若需数据库回退，按既有恢复流程协调 core/proxy 停机及快照修订，恢复经过验证的备份；恢复数据目录、主密钥和 Token 恢复日志必须保持一致。不得删除迁移记录来伪装旧 schema。

## R3 本地处置格式增量

迁移 `0026` 新增[显式终止记录](organizer-disposition.md)，备份计数和只读恢复核验包含该表、原 journal 与关闭修订的审计。旧二进制不具备关闭后拒绝恢复的约束，不能将含有效处置事实的数据库直接交给旧执行器。此增量尚未部署；未处置的未知写入保持占用，恢复到处置前的备份也恢复当时占用。R3 第八批的 `abandon_reviewed` version=2 保存独立的核验与管理员决定，原 IN_FLIGHT 仍保留；恢复必须使用理解该格式及其准入约束的配套二进制，见[处置契约](organizer-disposition.md#未知写入的只读核验与处置)。

## R3 旧备份接管增量

本地迁移 0028 将实际后台准入与 `verify-restore` 的只读格式检查分开。正式恢复配套当前原型时，必须保存本次新的非 nil UUID，在启动 core 前执行 `vane prepare-recovery --restore-id <UUID>`，回执丢失复用原 ID；整理执行/续跑在保护期内拒绝，未知写入核验和显式终止仍可使用。取消/处置与当前账号、根、媒体绑定核验后才能确认开放，详见[恢复准入](recovery-admission.md)。此增量尚不代表已有部署已升级。
