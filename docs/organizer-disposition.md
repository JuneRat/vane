# 未完成整理的显式处置（R3）

日期：2026-12-10。适用范围：本地原型增量、迁移 `0026`，尚未发布部署。验证结果见[项目状态](status.md)。本接口可读取远端事实并保存本地处置，不发送网盘写请求；对真实执行的处置仍由管理员主动提交。关联契约见[整理统一交接](library-requests.md#整理完成交接r2)、[整理业务契约](inbox-organizer.md)和[原型重设计](prototype-architecture-redesign.md)。

## 语义与资格

普通取消停止后续派发，保留已完成副作用和持久占用，之后可显式恢复。新增 `abandon_remaining` 表示**终止本执行的剩余计划并解除其占用**；它永久关闭本执行的恢复入口，不撤销网盘效果，不将原状态改为 COMPLETED，也不产生完整整理交接。

`abandon_remaining` 只接受没有 IN_FLIGHT 步骤且尚未 COMPLETED 的受检执行日志。可包含合法连续的 VERIFIED 前缀、剩余 PENDING 或确定 REFUSED；已完成步骤、原计划、journal/hash、取消和失败事实保持不变。PENDING 执行也可处置，但当前 worker 或恢复预约仍持锁时返回忙碌。日志版本与所有身份必须经过原领域还原校验。

通过 `abandon_remaining` 时，mkdir、move、rename 只要还在 IN_FLIGHT，就不能解除占用，包括成功回执已保存但尚未完成效果核验的情况。树暂时未变、旧 SHA1 未命中或没有回执都不能证明请求未发送；没有 mkdir ID 回执时不能从同名目录猜测归属。本处置不接受强制忽略、补写步骤或自选解除范围。

部分 VERIFIED 成果继续由原 journal 和审计保存。后续独立入库观察可以核对实际内容，处置不保证全部内容已经归档或入库。仍有其他未完成整理占用时，对应任务继续被阻止。

## 并发、事务与准入

处置使用与执行/恢复相同的会话锁顺序：原规则 Organizer → 全局 SyncRoots → 原 claims 中稳定排序的 SyncTask。锁忙返回冲突；锁释放前不开放恢复或入库。处置不要求打开整理写开关，也不在事务内调用外部服务。

短事务锁定 execution 行，重新比较调用方提交的 revision/hash，原子执行：

1. 插入独立处置记录，一执行最多一条。
2. 将 execution revision 增加 1，保留原 journal/status/hash。
3. 追加同状态和摘要的审计 checkpoint，其 detail 保存处置快照。

任一步失败全部回滚。revision 增量会拦截处置前已经等待行锁的旧 checkpoint；checkpoint 另拒绝已有处置的执行。恢复预约检查处置事实，数据库恢复控制入口也拒绝关闭的执行。进程启动原本就不自动重放整理写入，重启后同一执行仍不能恢复。

claims 和冻结范围行继续保存。任务准入通过领域恢复验证处置的执行、预演、规则、环境、revision/hash，并核对处置前与关闭修订的审计依据，才忽略这一个执行的占用。记录损坏、摘要或审计不匹配时拒绝准入；单纯存在一条处置 SQL 行不足以解除占用。历史候选按 128 条分页核验，避免一次载入全部执行日志。

## 管理接口

`POST /api/v1/organizer/executions/{id}/disposition` 使用现有管理 Bearer 或浏览器会话授权；浏览器写请求要求 CSRF 和同源校验。

```json
{"kind":"abandon_remaining","expected_revision":5,"expected_journal_hash":"<当前 journal 的 64 位小写十六进制摘要>"}
```

`abandon_remaining` 请求只接受上述三个字段（可选核验字段必须为空，mode 只可省略或为 `planned_layout`）。`expected_revision` 为非负整数；摘要必须匹配当前记录。GET execution、执行历史和预演中的 execution 均返回 `journal_hash` 与独立 `disposition`（未处置为 null），原 `revision` 仍以十进制字符串显示。200 返回 execution_id 和处置快照；快照 version=1，包含处置类型、执行/预演/规则身份、环境、expected_revision、closed_revision 和 journal_hash。记录时间由数据库与审计保存。

| 情况 | 响应 |
| --- | --- |
| 非法类型、摘要格式、修订或未知字段 | 400 |
| 管理授权缺失/无效；浏览器 CSRF/同源失败 | 401 / 403 |
| execution 不存在 | 404 |
| worker、恢复或任务会话锁忙 | 409 `organizer_busy` |
| 当前或已处置记录与请求 revision/hash 不匹配 | 409 `organizer_revision_changed` |
| abandon_remaining 存在 IN_FLIGHT 或已 COMPLETED | 409 `organizer_disposition_ineligible` |
| 对已处置执行提交恢复（写开关开放时） | 409 `organizer_disposed` |

同一原 expected_revision/hash 重复处置返回原快照，不再次增加修订或审计；不同修订/摘要不能覆盖原事实。写开关关闭时恢复仍首先按既有写入门禁拒绝。

处置入口包括管理 API 和迁移 0027 批次的控制台“终止剩余计划”按钮。退役规则仍允许此无远端写入处置。处置后显示“剩余计划已显式终止”，保留步骤和原状态，隐藏取消/恢复操作。

## 数据与恢复

`organizer_execution_dispositions` 以 execution_id 为主键和限制性外键；预演、规则继续由原 execution 的限制性引用保存。字段为 expected_revision、closed_revision（必须为 expected+1）、journal_hash、受检 JSON 快照、created_at。处置记录由业务入口一次写入，不提供修改或撤销接口；原 claims 和日志不删除。

备份清单纳入迁移 0026 的表计数。只读恢复核验先按实际迁移版本选择表，再恢复原日志与处置绑定、校验审计和对应处置资格；旧 schema 不要求存在新表。还原到处置前的时间点仍保留当时占用，不能从当前文件树反推历史处置。数据库恢复不会撤销已发生的网盘变更。

本批接入下节限定布局内的未知写入核验和处置；任意偏离布局的修复仍待完成。[旧备份恢复准入](recovery-admission.md)已在 R3 第九批接入，保护期间仍允许只读核验和显式处置。迁移 0027 的任务/规则退役与有界明细保留见[专题](resource-lifecycle.md)，它们不解除未知占用。


## 未知写入的只读核验与处置

R3 第八批本地增量把整理实体、状态、预演、执行日志、完成证据、处置和核验应用服务迁入 `vane-organizer`。接续第 6 项进一步迁入完整扫描、执行布局构造、新建与恢复资格及写执行应用服务，业务域依赖共享 core 与 cloud 业务端口，不依赖数据库或 HTTP；db 实现 `ReviewStore`，server 桥接共享网盘访问、存储和会话锁。实际驱动调用和生命周期仍由 server 装配，状态推进由 organizer 决定；library 规则与物化已在独立子批迁入业务域，见[物化契约](library-materialization.md)。依赖门禁同步维护，具体行为见[整理契约](inbox-organizer.md#keep-执行器)。

新增 `POST /api/v1/organizer/executions/{id}/review` 只读核验。要求 OPEN115 环境、RUNNING/NEEDS_REVIEW 状态且恰好一个 IN_FLIGHT 步骤，原规则、账号和根身份仍匹配。规则停用或退役不阻止核验；账号仍须 ACTIVE。沿用 Organizer → SyncRoots → 原 claims 的 SyncTask 会话锁，锁忙时拒绝；不要求打开网盘写开关。通过共享账号凭据与 P1 配额读取，沿用每次扫描至多 512 页、10,000 项及分页完整性检查。

```json
{"expected_revision":5,"expected_journal_hash":"<journal 摘要>","directory_id":"<可选的明确目录 ID>"}
```

可选 `mode` 为 `planned_layout`（默认）、`current_location`、`current_directory`、`current_directory_location` 或 `current_directory_contents`；默认模式按下述完整动作前后布局核验。revision 为非负整数，摘要为 64 位小写十六进制；目录 ID 是不以 0 开头的 1–19 位数字字符串。默认模式中，身份、内容、大小、SHA1、名字、父目录及原计划内其他对象均须匹配完整布局，遗漏、额外对象、扫描失败或截断均保留占用。目录 mtime 不参与效果匹配，当前 move/rename 文件可具有新的合法 mtime，并进入核验摘要。

- `before`：本次观察与动作前布局一致。即使已有成功回执，也只表达当前布局，不能证明原请求没有发送、被拒绝或以后不会生效。
- `after`：本次观察与该动作的完整效果一致。move/rename 按原文件 ID 核验；mkdir 使用原回执 ID，原回执不可替换。无回执时必须由管理员明确填写已核对的目录 ID，再核验其父目录、名字及完整内容；不根据同名目录自动认领，也不证明该目录由原请求创建。

仅观察到已有目录而没有回执/管理员 ID 时返回 `409 organizer_review_directory_required`。提供不适用或冲突 ID 返回 `organizer_review_identity_invalid`；不完整或偏离原布局返回 `organizer_scan_changed`。未发送的步骤、已完成执行、确定拒绝等不符合该入口，继续使用原处置或恢复规则。

200 返回 `review` 和 `review_hash`。默认模式 review version=1，绑定执行、预演、规则、环境、revision、journal_hash、当前步骤、布局位置、目录 ID 与来源、文件 mtime、world_hash 和观察起止时间。预览不新增数据库记录，不更改 journal 或解除占用。摘要绑定全部内容身份，但不包含观察时间，使提交时的新观察可以与用户确认的内容比较。

管理员接受观察结果后可调用原 disposition 地址：

```json
{"kind":"abandon_reviewed","expected_revision":5,"expected_journal_hash":"<journal 摘要>","expected_review_hash":"<确认的 review_hash>","directory_id":"<与核验一致的可选目录 ID>"}
```

提交时重新取得会话锁、读取执行与绑定、完整扫描，再比较确认摘要；变化返回 `409 organizer_review_changed`，不会自动接受新布局。短事务锁定 execution 行复核 revision/hash，并锁定规则和账号复核当前资格。处置、revision+1 和审计仍同事务保存。没有事务内网络请求。

新增处置快照 version=2、kind=`abandon_reviewed`，内嵌本次受检 review；沿用 0026 表，无新增 SQL 迁移。读库和恢复时从原日志重建允许布局，校验 review 绑定及布局摘要，再核对原/关闭修订的审计证据。原 journal/status/hash、IN_FLIGHT、回执、已验证前缀、claims 和冻结范围全部保留，永远不补写 VERIFIED/REFUSED/COMPLETED，也不产生完整整理交接。仅解除本执行占用并永久关闭恢复；其他未处置执行仍保护对应范围。

同一 mode/expected_revision/journal_hash/review_hash/管理员目录 ID 重试返回原处置，不重新访问上游。不同处置或确认内容不能覆盖已保存事实。控制台展示观察位置、时间和目录身份来源，确认前说明未知记录保留；提交失败后需重新核验。

远端读取不构成原子快照；本地锁不能阻止网盘外部修改或延迟请求在观察后生效。本处置记录的是管理员接受当前观察后终止剩余计划的决定，不是上游历史因果证明。超出原动作前后布局、下节文件当前位置、目录当前名称、受检目录当前位置或有限非空内容范围，目录身份无法确认或原绑定失效时仍保持保护。后续独立入库以新的实际观察为准。真实上游组合未在本批验收，验证仅使用离线效果模型和 Mock。


## 原文件的当前位置核验

2026-12-10 本地增量增加显式 `current_location` 模式，仅接受 RUNNING/NEEDS_REVIEW 中恰好一个 IN_FLIGHT 的 move/rename；mkdir 不适用，不接受 `directory_id`。默认 `planned_layout` 仍使用完整 before/after 核验。

```json
{"mode":"current_location","expected_revision":5,"expected_journal_hash":"<journal 摘要>"}
```

完整扫描仍只遍历原绑定收件箱、归档根、原计划已扫描的收件箱目录，以及 journal 中已 VERIFIED 创建的目录。只允许当前未决文件的父目录、名字和合法 mtime 改变；文件 ID、文件类型、字符串大小和 SHA1 保持，其他对象逐项与原布局及已验证前缀匹配。允许的父目录从受检计划派生，并加上 VERIFIED created_id，不从包含既有归档目录的 baseline 推断。

不遍历既有归档子树或任意新增目录。进入未遍历归档、跨根、文件缺失/替换/内容改变、额外对象、其他对象或目录身份变化、扫描失败/截断均拒绝。只凭“该父 ID 是一个目录”不能扩大核验范围。此模式不提供任意偏离布局修复、目录认领或网盘写入。

200 中的 review **总是 version=2、position=`current_location`**，即使当前位置恰好符合 before/after；新增 `location:{parent_id,name}`，mtime 沿用 `observed_mtime`。核验摘要绑定模式和位置；与默认模式的确认摘要不能互换。v1 默认布局不序列化 location，原 JSON 和摘要保持。还原 v2 时从原 journal 重建完整布局，仅替换受检文件的位置/mtime，再重新核对身份、范围、其余对象和整个 snapshot，不仅比较 world_hash。

```json
{"kind":"abandon_reviewed","mode":"current_location","expected_revision":5,"expected_journal_hash":"<journal 摘要>","expected_review_hash":"<确认的 review_hash>"}
```

提交重新扫描并比较摘要。位置或 mtime 改变需重新核验；确认后仍只终止剩余计划，原未知步骤、成功回执、已验证前缀、取消请求、原 journal/hash、claims、审计和冻结范围保留。无新迁移，0026 处置 version=2 内嵌受检 review；恢复与准入继续验证原/关闭修订的审计。终态重放必须匹配同 mode/hash/revision，返回原处置且不访问上游；错模式不能覆盖原事实。

控制台仅为 move/rename 提供范围选择，显示当前位置父 ID/名字；切换模式清除旧核验，取消确认不提交，冲突后重新核验。现有管理授权、浏览器 CSRF/同源和会话锁顺序保持。测试仅使用离线网盘 Mock 和隔离 PostgreSQL；本增量已纳入 `cca779d` 新固定候选，实际切换仍按[交付方案](prototype-delivery.md)执行。

本增量的源码指纹、完整 Rust/隔离 PostgreSQL、真实后端浏览器及失败夹具修正见[2026-12-10 验证记录](validation/organizer-current-location-2026-12-10.md)。

备份还原的 v1/v2 持久种子、审计同步损坏拒绝、claims 及原账号/配额/迁移逐值保留，已通过[实际镜像预验](validation/organizer-current-location-backup-2026-12-10.md)。预验之后已从完整提交固定新候选并完成[完整恢复矩阵](validation/recovery-current-location-candidate-2026-12-10.md)。

## 原创建目录的当前名称核验

2026-12-10 本地功能增量；完整 Rust、隔离 PG 与浏览器验证通过，已纳入 `4fc0bfd` 新固定候选并完成[完整恢复矩阵](validation/recovery-current-directory-candidate-2026-12-10.md)。新增独立 `current_directory` 模式，仅接受 RUNNING/NEEDS_REVIEW 中恰好一个 IN_FLIGHT mkdir。目录 ID 来自原持久回执，或在无回执时由管理员提供 `directory_id`；不能替换已保存回执，不能重用 baseline、原根或已 VERIFIED 创建对象。

先在原命令父目录的完整列表确认候选 ID/目录类型/父 ID，再允许读取其内容；不会因输入 ID 就直接读取跨根目录或任意归档子树。仅允许目录名称变化，父目录、目录类型、字符串大小、SHA1 及原布局/VERIFIED 前缀的其他对象必须匹配，候选必须为空。缺失、未知额外对象、其他目录身份变化、跨父目录、目录不空或观察不完整继续拒绝。

新 review 始终 version=3、position=`current_directory`，包含受检 `directory` 身份来源与 `location:{parent_id,name}`，目录 mtime 不作为稳定身份，`observed_mtime` 必须为空。模式、身份、名称和完整世界绑定摘要；受检还原从原 journal 与候选身份重建世界再完整核验。原 v1 before/after 和文件 v2 current_location JSON/hash 保持；不能互换确认摘要。

确认只保存独立 `abandon_reviewed` 处置、关闭修订及匹配审计；原未知步骤、回执、取消、journal/hash、claims 和冻结范围保持，不补完成、交接或网盘写入。终态同确认回放不读上游；错误模式/目录身份/摘要、取消或绑定窗口仍按原契约拒绝。本模式不证明原请求的历史因果关系，也不接受任意目录移动、内容或整体布局偏离。

```json
{"mode":"current_directory","expected_revision":5,"expected_journal_hash":"<journal 摘要>","directory_id":"<无回执时明确核对的目录 ID>"}
```

有原回执时省略 `directory_id`；无回执时必须明确提供，不能根据同名目录推断身份。确认请求另加 `kind:"abandon_reviewed"` 和本次 `expected_review_hash`，沿用同一 mode 和目录 ID。控制台只对 mkdir 显示当前名称选项，缺少候选 ID 时禁止核验；切换模式清除旧确认，409 后重新核验。现有管理授权、浏览器 CSRF/同源和三类会话锁顺序保持。

本子批验证入口见[目录名称核验记录](validation/organizer-current-directory-2026-12-10.md)。新 v3 处置已加入实际备份夹具，完整镜像结果以具名候选记录为准；真实实例及任意整体偏离布局仍按各自范围处理。

本目录名称子批的有/无回执 v3、原记录逐值保留和同步审计/重算摘要损坏拒绝已通过[新固定镜像实际还原](validation/recovery-current-directory-candidate-2026-12-10.md)；旧 v1/v2 候选结果保持原范围。

## 原创建目录的受检当前位置

2026-12-10 本地实现与隔离验证已完成；增加独立 `current_directory_location` 模式和 review v4，仅用于恰好一个 IN_FLIGHT mkdir 的明确目录身份。允许空目录的 parent/name 在原受检计划完整扫描的父范围或 journal 中已 VERIFIED 创建目录内变化；权限从原 journal 派生，不能由请求、归档 baseline 或新观察扩大。现有 `current_directory` v3 继续限定原父目录，文件 `current_location` v2 不接纳目录，原 v1–v3 JSON/hash 保持。

扫描必须先在已许可父目录的完整列表核对候选 ID、目录类型、字符串大小和 SHA1，再读取候选的空内容；原范围内其余对象、父目录身份和 VERIFIED 前缀仍须匹配。无回执时必须由管理员明确提供 ID，不能替换原回执或重用原根、baseline、VERIFIED ID。未遍历归档子树、任意新增父目录、跨根、非空目录、内容或其他对象变化、无法确认身份以及分页/预算不完整均拒绝。

v4 绑定独立模式、目录身份来源、`location:{parent_id,name}` 和完整世界，`observed_mtime` 为空；还原时从原 journal 重建世界并重新核验权限、身份和全部对象，重算摘要不能使跨范围伪造有效。确认仍只保存独立终止、revision+1 和审计，保留原未知 journal、回执、取消、claims 和冻结范围，不产生网盘写、完成或交接。同模式/身份/确认的终态重放须零上游读取。

本批完整源码门禁、受检扫描和 HTTP/浏览器已通过[功能验证](validation/organizer-current-directory-location-2026-12-10.md)，已纳入 `806a241` 新固定候选并完成[实际恢复矩阵](validation/recovery-current-directory-location-candidate-2026-12-10.md)；前代 `4fc0bfd` 保持目录当前名称范围。验证覆盖领域/受检扫描/服务、HTTP 锁和绑定窗口、事务回滚/取消/重启、控制台 CSRF/确认与窄屏，以及实际备份还原。

```json
{"mode":"current_directory_location","expected_revision":5,"expected_journal_hash":"<journal 摘要>","directory_id":"<无回执时明确核对的目录 ID>"}
```

有原回执时省略 `directory_id`；确认请求另加 `kind:"abandon_reviewed"` 和本次 `expected_review_hash`，mode/目录身份须保持。控制台仅对 mkdir 提供此范围，显示当前父 ID/目录名；切换模式清除旧确认，409 后重新核验，取消确认不提交。现有管理授权、CSRF/同源和会话锁保持。无新增迁移，0026 处置 version=2 内嵌 v4；旧二进制不接受该新模式，应按对应候选范围还原。

## 原创建目录的有限非空内容

2026-12-10 本地实现与隔离验证已完成。独立 `current_directory_contents` 模式和 review v5 只处理恰好一个 IN_FLIGHT mkdir：目录身份来自原回执或管理员明确 ID，父目录和名称必须与原命令一致。先在原父目录完整列表核对身份再读取候选，不从请求或新观察扩展遍历权限。

非空内容仅接受原受检执行命令中明确指向当前 mkdir 的 PENDING `MOVE_FILE` 文件的非空子集。这些文件须保持原 ID、文件类型、名称、非零大小和 SHA1；只允许父目录变为当前候选及合法 mtime 改变。其余原对象和 VERIFIED 前缀保持完整布局。空候选、新文件、子目录、其他整理项目的文件、改名、替换、内容变化、候选位置变化以及不完整分页均拒绝；看到子目录不会继续读取其内容。

v5 保存按 ID 排序的逐文件证据和完整世界摘要。恢复须从原 journal 重新派生允许文件集合，再重建整份世界并核验；仅重算摘要不能接受越界成员。v1–v4 保持原 JSON/hash 和模式资格，不能互换确认。提交重新扫描并核对全部证据，成员或 mtime 改变需重新核验；仍只保存独立终止、revision+1 与审计，原 journal、未知回执、取消、claims 和冻结范围保持，不补写步骤完成、不产生交接或网盘写入。

```json
{"mode":"current_directory_contents","expected_revision":5,"expected_journal_hash":"<journal 摘要>","directory_id":"<无回执时明确核对的目录 ID>"}
```

有原回执时省略 `directory_id`；确认另加 `kind:"abandon_reviewed"` 和本次 `expected_review_hash`，mode/目录身份保持。v5 返回 `files:[{id,name,size_bytes,sha1,mtime}]` 和候选 `location`；ID/大小保持字符串，mtime 可空。控制台仅对 mkdir 提供此范围，逐项显示文件名称、ID、大小和修改时间；切换模式清除旧核验，409 后重新核验，取消确认不提交。现有管理授权、CSRF/同源、三会话锁和事务资格保持。

无新增迁移，0026 处置 version=2 内嵌 v5；旧二进制不接受该模式，应按对应版本范围还原。本批源码与本地验证见[有限非空内容记录](validation/organizer-current-directory-contents-2026-12-10.md)，尚无 v5 新固定镜像恢复证据；`806a241` 和前代镜像保持各自旧模式范围。
