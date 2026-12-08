# 持久入库请求（R1–R4 本地增量）

日期：2026-12-08。适用范围：本地原型重设计增量、迁移 `0023–0025` 与 `0030–0031`，尚未发布部署。批次进度和验证结果只在[项目状态](status.md)记录；整体目标见[重设计方案](prototype-architecture-redesign.md)。

本轮贯通受限 Webhook → 固定目录身份 → 持久等待 → 范围入库 → 结果查询。仅执行指定子目录的新增、更新和安全物化，不推进缺失计数或自动清理。R2 已将整理完成交接接入同一调度入口，逐 proxy 授权见[节点契约](proxy-grants.md)。R3 首批的来源/范围/策略扩展与周期核对见[目录观察契约](library-reconciliation.md)。R4 首批将管理手动扫描接入同一请求模型；Webhook、整理交接和手动请求均为非清理请求，手动来源可显式选择任务根。R4 第三批将增量 cron 以独立来源迁入，同样只新增、更新，不授予清理资格。

## 模块与适配关系

| 模块 | 本轮职责 |
| --- | --- |
| vane-library | 请求不变量、路径范围、幂等重放、执行资格、等待/复核/取消/完成规则；定义 Store 和 Materializer 端口 |
| vane-cloud | 受控目录观察接口、完整分页与祖先身份核验；不创建独立凭据或配额 |
| vane-jobs | 通用请求状态、有界轮询、停止和等待退出；不判断入库完成或业务重试资格 |
| vane-db | 请求、受限凭据摘要、绑定代次和恢复核验；实现 Store |
| vane-server | HTTP 与共享上游调用适配，装配 worker；Materializer 适配现有 vane-sync 的安全落盘、固定运行和刷新逻辑 |

依赖门禁已纳入三个新 Crate。library 不接收 SQL、数据库连接、advisory lock 或 HTTP 类型；server 的适配器持有请求和任务执行锁，事务中不调用上游。播放继续使用独立的 proxy/resolver 路径，与新目录观察共用 `app.upstream` 的账号凭据、配额和冷却。

R1 保留原 sync_tasks、sync_runs、文件登记与物化器作为适配基础。业务请求已独立，R3 首批已有单层 Observation/Coverage 和受门控缺失处置；共享 cloud 的全部业务能力及 media/playback 拆分仍按后续批次推进，不能据新 Crate 数量声称整体架构替换完成。

## 身份与接口

管理员为一个已有同步任务签发一个调用凭据；每个凭据只能为该任务的子目录受理请求、查询和取消自己创建的请求。同任务的两个凭据也不能读取彼此的结果。

| 方法与路径 | 身份 | 结果 |
| --- | --- | --- |
| `POST /api/v1/sync-tasks/{task_id}/webhook-clients` | 管理凭据/管理会话 | body 为 `{"name":"moviepilot"}`；201 返回 `id`、`task_id`、一次性明文 `token`，响应 `no-store` |
| `GET /api/v1/sync-tasks/{task_id}/webhook-clients` | 管理身份 | 返回凭据 ID、名称、任务与启用状态，不返回 token 或摘要；本轮最多 100 条 |
| `DELETE /api/v1/webhook-clients/{id}` | 管理身份 | 204 撤销凭据，并请求取消其未完成工作 |
| `POST /api/v1/library/requests` | 上述受限 Bearer token | 必须包含 `Idempotency-Key` 和 `{"path":"Movie"}`；202 返回持久请求 |
| `GET /api/v1/library/requests/{id}` | 原受限凭据 | 200 查询该请求 |
| `POST /api/v1/library/requests/{id}/cancel` | 原受限凭据 | 202 持久记录取消；终态请求保持原结果 |

受限凭据由 32 字节随机值产生，数据库仅保存 BLAKE3 摘要。管理 Token 和旧 `VANE_WEBHOOK_SECRET` 不能用于上述请求接口。撤销后新受理、查询和取消均拒绝该凭据，待执行请求会停止，运行中的取消在物化器安全检查点生效。

`path` 是任务根内的相对子目录或对应的网盘绝对子目录；任务由凭据确定，body 不接受 `task_id` 或 `force`。拒绝空路径、任务根、越界、反斜杠、点段和过深路径。远端目录 ID 以字符串返回，防止大整数精度损失。

在上游支持自定义 HTTP 请求的动作里配置：

```text
POST http://<VANE_ADMIN_HOST>:19799/api/v1/library/requests
Authorization: Bearer <任务专用调用凭据>
Idempotency-Key: <上游事件的稳定唯一键>
Content-Type: application/json

{"path":"Shows/Series/Season 1"}
```

示例回包：

```json
{"request_id":"<UUID>","run_id":"<同一 UUID>","task_id":"<任务 UUID>","path":"Shows/Series/Season 1","directory_id":"9223372036854775800","state":"waiting","issue":null,"cancel_requested":false}
```

`run_id` 是预分配的逻辑运行身份，只有执行准入后才创建对应运行记录；202 表示请求已经落库，不表示扫描开始或入库成功。调用方保存 request_id，使用同一受限凭据查询结果。

同凭据、同键和规范化后相同路径复用原请求，不重新定位同路径的新目录，也不新建运行；同键不同有效路径返回 409。幂等键为 1–128 字节可见 ASCII。不同事件必须使用不同键，重试必须复用原键。撤销的凭据始终返回 401，读取他人请求返回 404。

## 管理手动扫描（R4 首批）

`POST /api/v1/sync-tasks/{task_id}/run` 使用管理身份/浏览器会话，浏览器写入仍验证 CSRF。原直接运行入口已替换为持久受理，202 返回与上文相同的请求视图，另含 `source=manual`、`scope=subtree`、`actions=upsert` 和 `manual: {mode,force}`。示例：

```json
{"mode":"FULL","directory":"Movie","force":false,"idempotency_key":"operator-scan-1"}
```

- `FULL` 为默认模式，必须明确给 `directory`；`/` 代表任务根，其他值必须是任务内的相对路径。`INCREMENTAL` 扫描任务根的近期文件，禁止 `directory`。两者均保存模式、根及目标目录身份。
- `idempotency_key` 可省略，服务端将为每次调用生成新键；需要安全重试的调用方应固定键。同任务、同键、相同目录/模式/force 返回原身份，任一选项改变返回 409。重放先于当前配置、容量、退役和恢复保护检查，不重新定位目录。
- 停用任务可以受理并以 `disabled` 等待；`force=true` 只允许本请求运行一次，不更改任务开关，不能绕过退役、恢复保护、容量或目录身份核验。
- 全局未终结请求上限仍为 10,000；每任务手动来源最多 1,000（含待复核）。容量满时新请求返回 429，原键重放不受影响。
- 忙时持久等待，不续跑其他请求或旧暂停任务。旧无请求 FULL 运行需先取消后重新提交扫描；本批不转换旧运行。已有请求分配的 FULL/INCREMENTAL 在冷却或重启后恢复同一个 run ID。
- 递归扫描仅新增、更新和安全物化，不推进 missing、删除预算或目录缺失裁剪。完整扫描方式不等于清理授权。

管理查询与操作：

| 方法与路径 | 结果 |
| --- | --- |
| `GET /api/v1/sync-tasks/{task_id}/library-requests?newest_first=true` | 最新在前，每页最多 100 条，`next_cursor` 作为下一页 `after`；默认仍按 ID 升序供已有调用方使用 |
| `GET /api/v1/sync-tasks/{task_id}/library-requests/{id}` | `{request,run,observation}`；运行尚未分配时 `run=null`，不把未开始误判成运行查询失败 |
| `POST /api/v1/sync-tasks/{task_id}/library-requests/{id}/cancel` | 202 返回更新后的请求；等待/运行中均持久取消，终态保持原结果 |
| `POST /api/v1/sync-runs/{id}/cancel` | 若 ID 属于持久请求则取消同一请求；原运行记录取消仍适用于旧运行 |

受限 Webhook 身份不能使用管理接口，也不能通过手动选项取得根访问权。控制台在任务同步页展示各来源请求、等待原因、取消状态和运行结果；`request_id` 深链在刷新后恢复。尚未分配运行时只查询请求；待复核提示取消原请求、核对原因后提交新键。请求详情开启自动刷新时每 2 秒查询，全局暂停时停止周期查询，手动刷新仍有效；历史列表翻页暂停自动刷新。

浏览器在当前标签页 sessionStorage 保存未确认提交的幂等键，回执丢失或刷新重试继续用同一键；成功收到回包后移除，下一次明确提交生成新键。存储中没有凭据。关闭标签页后的脚本重试仍需调用方自行保存键。CLI 的 `tasks run --idempotency-key KEY` 直接使用同一受理契约，`requests list/show/wait/cancel --task UUID` 使用上述管理接口；等待查询请求详情，即使 run=null 也不改为运行查询。成功、失败、取消、待复核、客户端期限到达的退出码分别为 0、3、4、5、6，详见[管理 CLI](admin-cli.md)。客户端退出/超时不隐式取消请求。

## 增量 cron 持久受理（R4 第三批）

`incremental_cron_expr` 继续采用 UTC、5/6/7 段语法，5 段补秒位；完整扫描 cron 仍禁止。调度器只受理请求，统一 library worker 负责运行、等待、取消与结算。`source=cron` 与单层目录轮转的 `scheduled` 独立，固定为任务根、`scope=subtree`、`actions=upsert`、INCREMENTAL；不携带 manual 选项，不能强制运行停用任务或取得清理资格。控制台显示“增量定时”，管理查询和 CLI `requests` 命令可直接查看、等待及取消。

迁移 `0031` 新增任务调度代次、`library_cron_cursors` 和请求的 `cron_trigger`，不改写旧运行。管理响应中的 `cron` 触发元数据包含 `generation`、规范化 `expression` 和 UTC Unix 秒 `due_at`；幂等键由调度代次和原到期时间派生，唯一性限定在任务内。受检构造、读取和恢复核验均验证触发时间属于该表达式、键匹配、根身份、来源和动作策略。

- **首次与配置变更**：新库/升级后的首次轮询从当前时刻之后的下一触发点开始，不追溯迁入前历史。表达式、启用状态、退役状态或任务绑定/物化配置改变时，数据库更新调度代次；即使两个轮询之间发生 A→B→A 也会重置新触发时间。全局物化策略变化继续通过请求绑定 revision 在执行前核验。
- **重复触发与重启**：短事务中复核任务启用、未退役、恢复保护和容量，将请求写入与游标推进一起提交。任一步失败整体回滚，重试仍使用原到期点。提交后重启由 worker 继续原请求，已分配运行保持 `request_id=run_id`，不另建运行。
- **漏过时段**：已初始化的游标跨重启保留；最早未受理到期点代表一次补扫，成功受理后直接推进到当前时刻之后的下一触发点，不逐个重放所有错过时段。时钟回拨不会使游标倒退；表达式无未来时间时保存空 next_due，直到配置变化。
- **有界积压**：每任务最多一个未终结 cron 请求（含 needs_review），全局未终结请求上限 10,000。旧请求未终结或容量不足时游标不前进，终结后最多再受理一次合并补扫。取消当前请求只取消该次工作；要停止后续定时触发，清空表达式或停用任务。
- **受理与执行**：受理固定数据库内配置的根身份，无网盘调用；实际执行前通过共享 cloud 核验根身份。账号冷却、不可用或任务忙不丢已受理请求。停用使原请求等待，重新启用后可继续；更改绑定/策略会使原请求待复核，不把原请求改指新目标。清空或修改表达式仅影响之后的触发，已受理请求保留。
- **旧暂停运行**：调度器不再自动续跑旧无请求的 INCREMENTAL、EVENT、PATH_TRIGGER 或 FULL。旧行和断点保留；它们会阻止新请求分配运行，需管理员显式取消旧运行后再运行新请求。只有当前持久请求自己拥有的暂停/遗留 RUNNING 可以按原身份恢复。

单层 `library::rotate` 仍独立轮转目录，既有 Observation/Coverage 与缺失门控不变。新 cron 只增补/更新，不推进 missing 或自动删除。旧备份恢复继续先离线准备、核验并明确开放；保护期间既不推进 cron 游标，也不受理新 cron 请求。备份清单记录游标数量，恢复核验覆盖游标数学关系、触发元数据及固定运行映射。

## 状态与重试

| state | 含义与处理 |
| --- | --- |
| waiting | 已持久受理；因任务忙、账号冷却/上游暂不可用、任务停用或进程停止而等待，保留原目标 |
| running | 同一逻辑运行已分配；进程退出后仍可能短暂保持该状态，不表示当前一定存活 |
| needs_review | 绑定/策略版本或目标身份改变，或列举截断、文件冲突、下载/落盘失败等使结果不完整；不会自动当作成功 |
| succeeded | 本次有界范围执行完成且无已知不完整项；不代表整个网盘原子快照或终端播放成功 |
| failed | 运行已确定失败；原结果可查询，不自动创建替代运行 |
| cancelled | 取消已经处理；此前完成的副作用不回滚 |

`issue` 给出固定分类：capacity、busy、disabled、cloud_unavailable、rate_limited、binding_changed、target_changed、stopping、incomplete、execution_failed 等，不返回上游错误体或凭据；整理核验的账号冷却与配额拒绝保留 rate_limited 等待原因。

needs_review 不自动改变目标或扩大策略。可取消原请求，处理目录身份、配置或冲突后用新键提交。已确定失败也须显式使用新键重试。重复原键始终返回原身份和结果。

受理时在事务外完成根身份、路径定位和目标祖先核验；短事务内重新核对调用凭据、任务启用状态和绑定代次。执行前重新检查授权、策略摘要、根和目标身份；获得任务执行权后再核对授权与配置。正在执行的 run 使用启动时的策略快照；任务配置修改与执行互斥，取消/撤销通过持久取消标记约束后续安全检查点。全局策略变化使后续领取/恢复转复核，不隐式切换已有运行的策略。

轮询每 2 秒最多访问 16 个到期请求。没有执行权的等待不保留目录全量对象、HTTP 连接或查询连接。Webhook 受理容量为全局 10,000 个、单凭据 1,000 个未完成请求（含 needs_review）；容量满返回 429，已受理的幂等重放仍可查询。HTTP 入口沿用共享 Webhook 限速器。

路径定位有 30 秒上限、累计 256 页、每页 200 项、单父目录 50,000 项及 64 层路径限制；完整性、唯一性或预算不满足时不返回已受理。执行另沿用 `path_trigger_max_dirs` 等物化预算，截断结果转 needs_review。该预算不是 10 万媒体容量验收结论。

## 持久化、恢复与数据映射

迁移 `0023_library_requests.sql` 增量添加：

- `sync_tasks.library_generation`：既有行初始化为 1；账号、远端根、本地根、同步选项、组件长度或 fsync 配置改变时触发器递增。运行序号和水位更新不改变该代次。
- `library_clients`：任务、名称、随机凭据摘要、启用状态；撤销保留身份。
- `library_requests`：调用方或整理来源和幂等键、format_version=1、受检目标快照、状态/问题、取消标记、运行关联和下次调度时间。

请求固定账号、根 ID/路径、配置代次、物化策略摘要、相对路径和目录 ID。请求 ID 与运行 ID 相同；唯一约束阻止一请求产生多个逻辑运行，外键使用 RESTRICT 保留恢复依据。数据库还原必须经过 Request 的受检构造。

迁移 `0030_manual_library_requests.sql` 为 `library_requests` 增加 `manual_options`，扩展来源/策略约束及 `(task_id,idempotency_key)` 的手动来源唯一索引。仅 manual 来源有选项，领域还原严格校验模式、force、范围与根身份；`sync_runs.requested_target_id` 扩展至请求所有的 FULL/INCREMENTAL。恢复核验按来源校验运行模式、范围和目标，包括分配运行后尚未写回 `run_id` 的窗口。旧行保持原身份和字段值，旧格式恢复投影补充空选项。

新表初始为空，旧运行不自动补成新请求，旧 Webhook 凭据也不自动转换；现有受管文件、真实目录和云端数据无需删除或重建。迁移只在隔离测试库验证；真实实例切换需另按明确范围执行。

受理后尚未分配运行、已分配但关联未写回、运行结束但请求尚未结算这三个窗口都以持久身份恢复。普通暂停任务不能替代新请求；新请求也不能借领取覆盖其他未完成运行。运行分配后按现有检查点恢复，并再次复核固定目录身份。

历史运行清理排除被 library_requests 引用的运行。请求身份、固定运行和幂等键保留；R3 迁移 0027 已接入[退役与有界明细保留](resource-lifecycle.md)。备份脚本按迁移版本记录新表计数；恢复核验检查请求格式、调用方任务绑定及运行的任务/模式/目标一致性。备份数据库不撤销已经发生的本地物化。

## 整理完成交接（R2）

最后一次效果核验将整理执行置为 COMPLETED 时，同一个短事务保存完成证据、逐目录交接审计和 `library_requests`。匹配到唯一任务的目录直接固定账号、根、配置代次、物化策略摘要和目录 ID；入库请求与交接记录使用同一 UUID，并沿用同一固定 run ID。任一插入失败时完成状态、审计和请求一起回滚，已有远端效果按整理 journal 核对后恢复，不能自动重放未知写入。

整理来源没有 Webhook 调用凭据。迁移 0024 将 caller_id 改为可空，新增唯一 organizer_request_id，并用 CHECK 保证两个来源互斥；请求还原必须经过 Origin 与 Request 构造。新完成意向保留自身身份，Webhook 幂等与结果归属保持原契约；两个来源不会凭相同路径隐式合并。

所有有效请求由同一个 library Worker 领取、核验、预约、恢复及结算。首次执行整理请求还要精确复核已验证归档目录的直接内容与原祖先身份。已经分配的运行恢复只重新核对身份与原路径，允许正常新文件；它不会被其他暂停运行替代。整理请求适用相同绑定/策略变更、忙碌等待及安全物化规则。后续入库失败或待复核不改写已经完成的远端事实。

管理接口 `GET /api/v1/organizer/executions/{id}/sync` 在原交接项增加 `library_request: {state,issue,cancel_requested}` 或 null，独立表达入库结果。PENDING/ACCEPTED 是交接审计及运行关联状态，入库是否完成以 library_request 状态及固定运行结果判断。无匹配、歧义或停用自动同步的目录保留原审计状态，不凭路径重新绑定到其他任务。

整理开始前，在 root registry guard 下预约受影响任务的 SyncTask 执行锁，并将任务身份及冻结的账号/归档根范围与 journal 同事务保存。活动、暂停、取消、结果未知或未完成的整理阻止对应 library 的物化；冻结范围也阻止之后新增的重叠任务。进程中断释放 session lock 后，持久占用仍生效。已验证 COMPLETED 或迁移 0026 的[无在途显式终止](organizer-disposition.md)经完整证据还原后解除占用。未知写入亦可经[完整布局核验与显式处置](organizer-disposition.md#未知写入的只读核验与处置)解除；未处置或核验不完整时仍保护。迁移 0027 的退役保留原执行和 claims，不能通过普通同步或删除审计绕开。

`organizer_task_claims` 保存受影响任务，`organizer_claim_scopes` 保存冻结的账号与远端根身份/路径。整理占用状态由原 journal 决定，没有独立可擅自重置的完成标记。网络调用均在事务外；任务锁跨外部操作保留，但不持有开放 SQL 事务。

本批仅为新完成的执行建立统一请求，不自动改写迁移 0022 的既有交接或历史 COMPLETED。真实实例的旧待处理交接转换须在明确切换范围中处理；本轮未执行切换。整理完成后的持久意向不能因 Webhook 队列容量满而丢弃，后续新 Webhook 按同一全局未完成计数拒绝；历史退役已由迁移 0027 接入；整理准入容量仍待 R3 完善。

## 与旧入口的过渡

`POST /api/v1/sync/trigger-path` 与 `deploy/trigger_path.py` 仍使用[旧 Webhook 契约](ecosystem-triggers.md#旧接口接入)，不会自动获得新请求的持久等待和结果归属保证。新接入优先使用本文接口。整理新完成请求、管理手动扫描及 CLI 请求操作已接入同一入口；[NAS 管理脚本](../deploy/admin_request.py)调用管理 CLI，使用管理身份，不混用旧共享密钥或受限 Webhook 凭据。旧增量 cron 已按上文迁入；旧事件执行路径仍在后续批次收拢，R4 再完成旧数据切换与被替代路径移除。

R3 本地增量允许管理员在没有 IN_FLIGHT 且 worker 已停止时[终止剩余计划并解除该执行占用](organizer-disposition.md)。普通取消仍保留占用；显式处置保存原 journal/status/hash、递增修订并关闭恢复，不生成完整整理交接。未知写入需经过只读布局核验、确认和提交前复核，再以独立处置解除占用；原 IN_FLIGHT 和 journal 保留。

## 资源容量等待

R3 共享同步容量覆盖目录请求、事件、手动运行与修复，取得任务锁前检查。容量不足时持久请求保持 `waiting`，`issue=capacity`；后续轮询继续，取消与重启语义不变。配置和其他后台份额见[资源准入](resource-admission.md)。
