# 115 收件箱规则整理

控制台首页和整理归档角标共用 `GET /api/v1/overview` 的 `counts.organizer_needs_review`（十进制字符串）。每条仍为 `NEEDS_REVIEW` 且没有终止记录的整理执行对应一条同名告警，以执行 ID 跳转到核验记录。该计数不含临时预演冲突或后续入库失败。打开记录不会重新发送网盘写入。

保存规则时，若折叠的改名步骤缺少必填字段，控制台展开对应步骤并定位首个无效输入。正则语法和执行资格仍由服务端校验。

RC8 已发布并部署本机，包含规则、纯内存样本试跑、只读预演，以及默认关闭的 KEEP 执行 API / 后台工作器 / 控制台进度与恢复；历史真实验收范围为小写 `.mp4` + KEEP，见 [RC8 发布记录](history/releases/release-0.4.0-rc.8.md)。2026-12-07 用户确认继续扩展视频格式、字幕和多视频目录，随后明确视频格式不应另设执行白名单；执行日志 version 2 已实现并纳入当前本地固定镜像，验证与未覆盖项见[格式扩展验收](inbox-organizer-formats.md)。三份指定 MP4 的[真实 KEEP 归档](validation/organizer-live-handoff-2026-12-12.md)已完成，生产整理写开关保持关闭；其他真实文件写入仍按具名授权执行，不以逐种格式实测作为额外准入条件。功能只处理显式配置的收件箱，不扩展为媒体库全局重命名或外部刮削。历史协议证据见[小写 MP4 单文件观察](open115-organizer.md#文件实测结果2026-12-06)，完整证据见[KEEP 验收记录](history/acceptance/inbox-organizer-acceptance.md)，部署方案见[上线与恢复步骤](inbox-organizer-deployment.md)。

2026-12-12 新增[命名方案与 AI 兜底](organizer-ai-naming.md)：单规则方案、按组候选提取、原文依据校验、不可变预演修改与现有执行交接。真实 AI 接口和新增真实改名样本尚未验收，当前写开关保持关闭。

## 从规则到人工核对

新建规则时，选择收件箱后以目录名建议规则名称。手动修改过的名称会保留。编辑器底部显示来源、目标和执行方式。目录选择时提前检查根目录、相同目录和父子路径，保存仍由服务端核对真实目录关系。

预演中展开「对比整理前后目录」可查看视频与字幕的相对路径。未勾选时显示所有预演就绪项，勾选后只显示所选项。跳过项与杂项不在树中。预演就绪仍须满足执行条件，展开目录树不会选中文件或发起写入。

从[云下载](open115-offline-tasks.md#管理台)可选择同账号收件箱。待处理中心显示来源 ID。有预演文件时逐项列出视频和字幕的相对路径与目标季目录，缺少文件证据时不推断字幕归属。当前页面内从待处理列表进入修正再返回，保留搜索词、异常原因和页码。保存新预演后按来源 ID 定位仍存在的编辑组，执行选择需重新勾选。

持久化预演的创建与读取结果附带快照绑定的 `rule_hash`。控制台读取到规则停用、退役或摘要不一致时只展示旧预演，重新预演前不能沿用原选择。执行仍由服务端复核计划、绑定、写入授权和云端事实。对标记为待核验或写入未知的执行，控制台隐藏取消与继续按钮，保留核验和审计入口。

待处理中心按异常原因提供核对建议，有目标文件夹时显示按当前规则推算的预计位置。遇到同名目标请先检查已有文件。需要修正命名时保存为新预演，再核对去向。

## 定时检查与自动归档

规则默认手动。设置 `config.check_minutes` 为 5–1440 的整数即可定时预演，Web 初选 30 分钟。停用、退役或移除间隔即停止调度。调度器每轮最多选 16 条到期规则，按规则加锁，共用整理容量和账号配额。每次检查开始前持久登记下次时间并消耗上次观察，成功后从完成时重新计时。进程重启沿用持久进度，错过多个周期只检查一次。未变化的只读预演复用最近计划。周期扫描不调用 AI，手动预演仍按配置使用 AI。

自动移动和改名需要同时满足以下条件。

- 部署许可和 Web 全局写入均开启。两者默认关闭，手动执行和恢复也受这两个开关约束。
- 规则显式保存 `auto_execute=true`，配置了检查间隔，使用 KEEP 且关闭 AI 兜底。
- 连续两次到期扫描完整且计划摘要一致，包含规则绑定、来源条目与已占用目标名。规则更新、扫描中断或检查时写入关闭都会清除此前的稳定性依据。
- 至少一个可执行项。除隔离项外全部就绪，任一冲突或命名失败均保留预演供人工处理。
- 该规则无尚未处置的未完成执行。取得执行锁后再次检查，并按现有执行流程复核基线和写入许可。限流暂停、未知结果或重启均不会自动恢复旧执行。归档后沿用规则的入库交接与媒体刷新。

## 番号多版本预设

在「命名与入库」选择「番号多版本」后可编辑并试跑。仅替换两条管道及目录回退，保留原有验收方案、AI 和清理设置。旧番号验收正则可能拒绝版本名，请先检查。不会自动改写已有规则或已归档文件。

输入以 2–8 个英文字母和 2–6 位数字组成的编号开头，用空格、短横线、点或下划线分隔。支持 4K/2160p、LTX、U、UC、C/CH/CHINESE 和 VR，末尾支持 CD、PT、PART、DISC、DISK 加 1–99（可补零）。按[命名方案](organizer-roadmap.md#第一阶段--可编辑命名预设)排序，Original 标签被移除。未知标签不通过该正则。默认只合并同一来源组内的版本，已有作品需显式开启追加。

## 正则管道规则引擎

`vane-organizer`（R3 第八批从 core 迁出）零 HTTP / DB。配置经 `OrganizerEngine` 编译校验，DB 规则经 `OrganizerRule::new` 还原；计划读取经 `OrganizerPlan::restore` 校验并重新求值，域实体不直接反序列化。2026-12-06 按用户补充要求，将原固定的去广告 → 编号 → 后缀 → 分片流程替换为两条有序管道：`folder_pipeline` 产出目标文件夹名，`filename_pipeline` 产出视频基名。编号格式、后缀映射、分片识别都只是可删除、编辑、停用或重排的示例步骤，引擎没有编号字符集、后缀白名单或 CD 分片语义。

配置 `version=2`、`min_video_bytes`（默认 100 MiB）、`folder_pipeline`、`filename_pipeline`、`folder_fallback_to_directory`（默认 true）、`cleanup_mode`（默认 KEEP）。每条管道含 `input` 和 `steps`；每一步含 `name`、`enabled`（默认 true）及 `operation`：

| operation.kind | 字段与行为 |
| --- | --- |
| REPLACE | `pattern`、`replacement`、`replace_all`（默认 true）、`require_match`（默认 false）。替换全部或第一次匹配；未命中原样通过，必须命中时未匹配则整项跳过 |
| EXTRACT | `pattern`、`replacement`。将捕获组模板展开为整个下一步输入；必须命中，多次匹配产出不同字符串时按管道目标标为文件夹歧义或视频名冲突 |
| UPPERCASE / LOWERCASE | 无额外字段，Unicode 大写 / 小写转换 |

替换和提取均支持 `$0`（整个匹配）、`$1` / `${1}`、`$name` / `${name}`、`$$`（字面美元符号）。紧接文字使用 `${1}suffix`，未知捕获组或不完整引用在保存/试跑时拒绝，未参与匹配的可选组展开为空。Rust regex 语法可用 `(?i)` 忽略大小写，不支持环视或模式内反向引用；没有脚本求值。停用步骤也校验正则与引用，运行时原样通过。

文件夹管道输入可选 `VIDEO_STEM`（原视频名，去扩展名）或 `DIRECTORY_NAME`（收件箱根下的下载目录名）。前者开启 `folder_fallback_to_directory` 时，视频管道仅因必须匹配的步骤未命中才回退目录；无效/歧义输出不能通过回退掩盖。目录可提取时也与视频结果核对，两者不一致则整项跳过。后者对裸视频没有输入，整项跳过。

视频管道输入可选 `VIDEO_STEM`、`DIRECTORY_NAME`、`MATCHED_SOURCE`（产出文件夹名的原视频/目录名称，默认）或 `FOLDER_NAME`（文件夹管道最终输出）。每一步只使用上一步输出，空管道原样通过。视频原扩展名及大小写自动保留；字幕跟随归属视频的新基名，保留原语言后缀与字幕扩展名。

以下配置没有编号规则：以下载目录作为文件夹，将 `广告-标题_2026_ch_part01.mp4` 依次改成 `标题-2026-字幕-片段1.mp4`：

```json
{
  "version": 2,
  "min_video_bytes": 104857600,
  "cleanup_mode": "KEEP",
  "folder_fallback_to_directory": false,
  "folder_pipeline": {"input": "DIRECTORY_NAME", "steps": []},
  "filename_pipeline": {
    "input": "VIDEO_STEM",
    "steps": [
      {"name": "去广告", "enabled": true, "operation": {"kind": "REPLACE", "pattern": "^广告-", "replacement": ""}},
      {"name": "中文标记", "enabled": true, "operation": {"kind": "REPLACE", "pattern": "_ch_", "replacement": "_字幕_"}},
      {"name": "分片标记", "enabled": true, "operation": {"kind": "REPLACE", "pattern": "part0*([0-9]+)$", "replacement": "片段${1}"}},
      {"name": "分隔符", "enabled": true, "operation": {"kind": "REPLACE", "pattern": "_", "replacement": "-"}}
    ]
  }
}
```

约束与计划安全：

- 每条管道最多 32 步，步骤名 1–64 字节；正则 1–256 字节，替换模板最多 1024 字节，均禁止控制字符。线性 regex 引擎，单条编译/DFA 预算各 128 KiB，嵌套上限 32。配置错误包含管道与步骤序号，错误信息不回显正则或原始外部内容。
- 中间字符串最多 1024 字节；最终文件夹名、视频基名和带扩展名目标最多 255 字节，禁止路径分隔符、控制字符、`.` / `..`、首尾空白、尾随点及非法文件名字符。允许中文和任意合法名称；中间非法字符可以由后续步骤删除。
- 同一个下载目录的全部主视频必须产出完全一致的文件夹名。同一目标路径下多个视频最终基名须各自唯一（NFC + 小写比较，即使扩展名不同也不能只靠扩展名区分）；引擎不再自动猜测分片或追加 `-CDN`，用户可通过正则显式实现。原输入顺序保留的不同合法后缀可构成不同视频名；单视频显式分片标记也由管道决定是否保留。
- 复用运行配置的 `video_extensions`，支持 srt/ass/ssa/vtt/sub/sup/idx 字幕；裸视频仅绑定同目录、原基名完全相同的字幕，可带 `.chs/.cht/.zh/.en/.jp/.ja/.zh-cn/.zh-tw`。单主视频目录可回退唯一字幕，但与小广告视频同名的字幕不绑定；多视频仅精确绑定。
- 目标同名文件和文件夹都跳过，比较用 Unicode NFC + 小写。计划内同目标文件夹或共用源文件时双方均跳过；未命中/歧义项不含任何移动或清理动作。

「更多模板与原名保留」中的「按编号整理」提供去广告、提取编号、转大写、ch/chinese → C、数字/字母分片替换和后缀提取，用户可以全部改写。示例后缀按原名顺序输出，只有显式正则步骤做合并，不进行隐式白名单排序或通用去重。「沿用目录名和视频名」使用目录名 / 原视频名，无步骤、关闭回退；不会改变体积阈值和清理偏好。

DELETE/MOVE_TO_TRASH_DIR 只显示拟清理文件、子目录和原下载目录，没有云端执行入口；KEEP 保留全部残留，仅在写开关开放并显式确认支持项后执行归档。非法输入或不完整目录拓扑拒绝整个快照，不生成部分计划。

此前固定规则格式仅在离线开发阶段使用，未部署。旧 `strip_patterns/code_patterns/uppercase_code/suffix_replacements/preserve_suffixes/auto_detect_parts` 配置字段不兼容并明确拒绝，离线草稿需重建；新摘要使用 `organizer-plan-v2` 标记，旧计划需重新预演。没有自动把旧摘要认证为新规则动作。

## 目录与快照安全

收件箱、目标、配置的杂项回收目录均要求规范的非根十进制 ID（字符串，不接受 `00`），彼此不能相同或互为祖先/子目录。保存时实时查询 `dir_ancestors`，路径须匹配实际位置。收件箱与同账号全部同步根不得重叠，含停用任务；同步任务新增/归属根变更反查整理收件箱。不同规则的收件箱也不得重叠或充当另一个规则的目标/回收目录；归档目标可以位于同步根内。

规则/同步根保存先在事务外读取注册表和祖先链，再在短事务中持全局 `SyncRoots`（0x05、nil UUID）锁复读注册表。复核期间配置变更返回 `409 organizer_registry_changed`。规则 PATCH/DELETE/预演持 `Organizer`（0x06、规则 UUID）try-lock，忙返回 `409 organizer_busy`；普通完成显式解锁，取消沿用守卫断开会话。所有 HTTP 均在事务外。

扫描复用共享 `UpstreamCalls`、`TokenOrchestrator` 和 `Channel::List / QuotaClass::Incremental`（P1），没有独立凭据或轮询。最多 8 层目录，目标重名检查和收件箱扫描合计最多 10000 个条目、512 页，每页 200。整理预演要求每页 count 稳定且终页完整计数吻合；分页游标与返回条目数吻合、无重复 ID/错误父目录。无 count、过滤缺项、计数变化、超限或 HTTP 失败均拒绝保存部分计划；扫描前后复核根位置。

接续第 6 项观察子批已将完整扫描和执行布局构造服务归入 `vane-organizer`。`DirectoryReader` 仅提供共享 cloud 的 `ListPage/FileEntry` 与类型化读取错误；server 适配共享准入、驱动和操作期限。`CompleteScan` 私有持有全轮预算，预演的目标重名读取和 BFS、执行/恢复/只读核验的已知目录遍历共用同一完整性规则。现有归档子树不递归，原收件箱目录或执行创建目录须先在预期父目录观察到精确身份；未知 mkdir 不能凭同名认领。分页失败不会返回部分布局。依赖为 organizer → cloud/core，没有 HTTP、数据库或凭据类型进入域服务。验证见[观察服务证据](validation/redesign-organizer-observation.md)。执行编排归属见下节；入库物化继续按独立子批迁入。

BLAKE3 摘要绑定版本标记、实际求值动作、管道配置（含步骤顺序与停用状态）、运行视频扩展名、规则/账号/源/目标/回收目录，以及源 ID/父 ID/名称/相对路径/类型/体积/SHA1/mtime、目标已占用名称。输入顺序不影响摘要；元数据或求值变化导致旧摘要还原失败。源 ID 与体积在 JSON 中均为十进制字符串。上游没有原子目录快照，**执行必须重新核验完整源事实和目标，不能凭 hash 直接写入**。

## Admin API

沿用 Admin Cookie + CSRF / Bearer、`no-store` 和 JSON DTO 未知字段拒绝，日常规则最多 512 条；退役与历史查询见[R3 生命周期](resource-lifecycle.md)。

| 接口 | 当前行为 |
| --- | --- |
| PUT `/api/v1/organizer/write` | 提交 `{enabled,revision}`，revision 取规则列表的 write_revision，首次为 null。部署不许可时拒绝开启，过期修订返回 409。开关持久保存，部署许可恢复后仍按已保存值生效。 |
| GET `/api/v1/organizer/rules` | `{rules,next,write_enabled,write_block_reason,deployment_allowed,web_enabled,write_revision}`；退役对象默认隐藏，`retired=true` 使用每页 100 项的 UUID 游标；关闭时原因为 `organizer_write_disabled`，开放时为 null，规则附最近预演摘要 |
| POST `/api/v1/organizer/rules` | 创建规则，201 返回配置 |
| PATCH `/api/v1/organizer/rules/{id}` | 部分更新，省略保持；trash 字段 null 清空，config 整组替换；`enabled` 仅启停时不访问网盘，退役后拒绝修改 |
| DELETE `/api/v1/organizer/rules/{id}` | 204，永久退役并保留原配置、根、预演、执行与恢复依据；重复幂等，活动锁忙时拒绝 |
| POST `/api/v1/previews/organizer-rule` | `{config,entries,existing_target_names?}`；最多 256 KiB、256 个条目与 256 个目标名，纯内存且零业务写入/上游请求，返回原计划字段和 traces |
| POST `/api/v1/organizer/rules/{id}/plan` | 只读扫描，保存 DRY_RUN/PLANNED，返回 run_id/plan_hash/items、cleanup_mode、execution_supported_item_ids、execution_block_reasons、write_enabled 和 execution:null |
| GET `/api/v1/organizer/runs/{id}` | 重新验证摘要并读取保存计划，附已有 execution 或 null |
| POST `/api/v1/organizer/runs/{id}/execute` | 校验 `{plan_hash,selected_item_ids}`；重复/未知/不可执行项 400，开关关闭 409 `organizer_write_disabled`；通过完整事实核对后持锁受理 202，返回执行记录；每份预演只消费一次 |

创建字段：`name,account_id,source_dir_id,source_dir_path,target_dir_id,target_dir_path,trash_dir_id?,trash_dir_path?,config?,auto_trigger_sync?`。config 省略使用领域默认值，auto_trigger_sync 默认 true。完成同步意向与后台派发、分页界面状态均已接通，两份指定样本的真实交接通过。entries 包含 `file_id,parent_id,name,relative_path,is_dir,size_bytes,sha1,mtime`；无 SHA1/mtime 传 null，嵌套目录条目不可省略。运行模式/状态以 `vane-core::enums::OrganizerRunMode/OrganizerRunStatus` 为事实源。

项状态：READY、SKIP_UNMATCHED、SKIP_AMBIGUOUS_FOLDER、SKIP_FILENAME_CONFLICT、SKIP_AMBIGUOUS_SUBTITLES、SKIP_TARGET_EXISTS、SKIP_PLAN_CONFLICT、SKIP_INVALID_NAME。files 包含源事实与目标名，cleanup 包含拟清理事实，remove_source_dir 单独标明原目录处理。

READY 仅表示预演就绪；执行支持列表独立判断，不依赖写开关。`execution_block_reasons` 是仅包含 READY 不支持项的 `{item_id: code}` 映射，无原始上游错误；GET 保存计划也返回此映射。各项只给出首个拒绝原因，后端执行时仍校验整组选择：

| code | 含义 |
| --- | --- |
| KEEP_REQUIRED | 必须使用 KEEP，且没有清理动作 |
| UNSUPPORTED_FILE_TYPE | 类型不在执行范围，或没有精确保留原扩展名 |
| MISSING_FILE_IDENTITY | 任一视频/字幕为空或缺少 SHA1 |
| SOURCE_NAME_CONFLICT | 原文件移入同一归档目录会重名 |
| RENAME_CYCLE | 改名依赖形成循环 |
| INVALID_SELECTION | 其他计划或选择约束不满足 |

控制台区分预演就绪与满足执行条件，显示逐项拒绝原因，并在选择摘要和执行确认中分别统计视频、字幕。开关关闭时仍可查看原因，不能执行。

## 控制台与验收

从「收件箱整理」进入 `#/storage/organizer`。新增规则默认收起视频大小和杂项设置，摘要显示当前取值。停用、启用和永久退役位于「管理规则」。打开预演后自动定位到结果，计划编号与摘要可在「计划标识」中查看。

规则编辑器含 DirectoryBrowser、阈值/清理方式、两条正则管道的输入选择与步骤增删/停用/上下移动，以及可载入的编号示例和清空步骤入口。样本每行 `相对路径|字节数`，目录以 `/` 结尾，省略体积取当前阈值与 100 MiB 中较大值，自动补齐目录。试跑额外返回 `traces`：源文件、管道目标、输入来源、初始输入、每步序号/名称/输入/输出/状态及最终结果。状态为 APPLIED/DISABLED/NO_MATCH/REQUIRED_MATCH_MISSING/AMBIGUOUS/OUTPUT_LIMIT，遇错误即停止当前管道；目录回退单独显示尝试结果。诊断仅用于样本，不写快照也不改变 hash，累计字符串与记录预算超过 2 MiB 拒绝试跑。编辑规则/样本立即清空旧试跑结果并取消旧请求；离开沿用未保存确认。预演支持勾选、跳过状态、目标名、杂项 Drawer、最近计划读取，执行按钮仅在开关开放、KEEP、所选项全部受支持且预演未消费时可用；确认后显示逐步进度。执行记录支持取消、显式恢复与分页审计，刷新页面可从规则的执行历史重新定位。

离线测试覆盖可编辑示例真值表、中文/非编号名称、管道顺序/停用/空步骤、首个/全部替换、捕获组重排/命名/可选组/美元符号、必须命中、诊断与摘要一致、字幕误绑、名称/目标歧义、KEEP、正则及输出/诊断限制、Unicode/长度/精度、目录拓扑、摘要篡改以及扫描分页故障。PG18 用例在 `pg_admin/organizer.rs` 与 `sessions.rs`，均标 `#[ignore]`，覆盖 CRUD/预演往返、双向隔离、锁忙、篡改、HTTP 失败无部分落库、CSRF 和试跑零上游；未配置 `VANE_TEST_DATABASE_URL` 不视为真实 DB 验收通过。Playwright 覆盖草稿无误保存、旧结果失效、配置提交、计划勾选、执行禁用、杂项 Drawer、严格 CSP 和 390px/1440px 浅深色；截图在 `target/web-console-review/organizer*.png`。

2026-12-06 初版离线验收：fmt、全 Workspace clippy（-D warnings）、默认 Rust 测试 420 项通过 / 220 项按约定忽略；独立临时 PostgreSQL 18 容器完整 pg_admin 95 项通过，4 项整理/会话复核通过；Web typecheck/lint/build 及 13 项离线 Playwright 通过。管道改版最终验收：fmt、全 Workspace clippy（-D warnings）通过；默认 Rust 测试 427 项通过 / 220 项忽略（含 20 项纯引擎测试）；独立临时 PG18 的 4 项整理/会话测试通过，覆盖自定义管道 JSON 往返、新旧预演恢复和写执行关闭；Web typecheck/lint/build、14 项离线 Playwright 通过，新增展开步骤和逐步诊断的 390px/1440px 浅深色截图复核通过。全量 Rust 的 Wiremock 测试在允许本地套接字的环境运行，全部使用离线 Mock；临时 PG 容器及子数据库已清理。前端构建仍有单个 bundle 超过 500 kB 的提示，不影响构建成功。

真实写接口已观察 mkdir、单文件移动、小写 `.mp4` 政名和同名冲突行为；两份指定样本的完整 KEEP 和完成后 PATH_TRIGGER 受控验收通过。字幕、其他扩展名、批量及删除仍未验证，详见[协议记录](open115-organizer.md)。专用验收授权不等于正式云端写入授权。

## KEEP 执行器

接续第 6 项执行子批已接入 `vane-organizer::ExecutionAdmissionService/ExecutionService`。域服务拥有新建受理、精确预演与运行身份、显式恢复资格、checkpoint 顺序、取消检查和写结果后的恢复推进。`ExecutionRun` 私有封装计划、journal、环境、修订与执行 ID，还原核对计划绑定和非负修订；新受理保存后才返回接受，恢复复读必须仍属于已锁定的原规则，已处置执行不能清除取消标志。端口分别提供存储、完整观察、受控写入与不透明会话占用；server 适配 PostgreSQL 会话锁、原子完成交接、共享 cloud、HTTP 和进程生命周期。实际写结果仅为确定未发送、回执、限流、明确拒绝或未知；未知副作用继续由原 journal 保存，不自动重放。故障证据见[执行服务验证](validation/redesign-organizer-execution.md)。

新建执行日志 `version=2` 接受绑定完整预演的 READY 选择，包含快照 `video_extensions` 识别的视频及已绑定的 SRT/ASS/SSA/VTT/SUB/SUP/IDX 字幕。类型识别忽略扩展名大小写，目标必须精确保留原扩展名和大小写；每个视频、字幕都须非零大小并具有 SHA1。严格 KEEP，全部清理动作仍被拒绝。预演与执行共用同一视频格式配置，不再额外限定 MP4/MKV；默认包括 MKV、MP4、ISO、M2TS、TS、AVI、MOV、WMV、FLV、WEBM、MPG、MPEG、M4V、RMVB、VOB、3GP、TP、TRP，用户配置的其他视频扩展名同样适用。未被预演识别为视频或绑定字幕的文件仍按杂项保留。

一个下载目录可含多个主视频，须产出同一目标文件夹和互不冲突的视频名；字幕沿用前述精确归属和单视频回退规则，多视频不猜测归属。未绑定字幕、小视频、其他杂项和原目录全部保留，不单独挑选某个字幕跳过后执行同一项。所有命令由预演重新生成，名称来自 version 2 的正则管道。目标文件夹逐项新建，视频和字幕单个移入，再按依赖顺序改名；完全相同的文件名跳过改名。多个原文件名经 NFC/小写后重复，或改名形成循环时，在任何写入前拒绝，不自行添加临时名，也不使用批量写接口。

RC8 的日志 `version=1` 继续按原小写 `.mp4`、无字幕规则重建命令并恢复，状态推进不改版本，不能借旧日志加入新类型。日志版本与规则配置 `version=2` 是不同契约；未知日志版本拒绝。新程序可读取两版，RC8 不能读取新 version 2 日志；部署后若已产生新日志，回退必须恢复匹配的旧备份，不能直接把旧二进制接入含新日志的数据库。迁移仍为 0022，没有新增或改写 SQL。

`organizer_executions`（迁移 0020/0021）保存 OFFLINE 或 OPEN115 日志，与不可变 DRY_RUN 分开；一个预演只能消费一次，恢复必须使用已有 execution ID。状态为 PENDING / RUNNING / COMPLETED / CANCELLED / PAUSED_RATE_LIMIT / NEEDS_REVIEW / FAILED。逐步状态为 PENDING / IN_FLIGHT / VERIFIED / REFUSED，成功回执与核验结果分别持久化。规则、预演、选择、baseline 不可变；还原重新构造命令和校验生命周期，checkpoint 要通过单步后继校验及 revision CAS，禁止跳步、倒退或改写事实。

执行使用组合根的唯一 TokenOrchestrator、UpstreamCalls::mutate 和 P1 Incremental 配额；准入与操作期限各 30 秒。写驱动不重试，共享服务仅允许明确鉴权拒绝后的凭据恢复重放，未知网络/服务结果不重发。每次运行先以 rule → SyncRoots 顺序取会话 try-lock；持锁期间没有打开的数据库事务。每次写前后复查当前规则 fingerprint、ACTIVE 115 账号、注册根隔离与祖先路径。

baseline 绑定完整源树和目标根直接条目。每轮共用 512 页 / 10,000 条预算，只有在父目录中看到确切 ID/名称/类型的已知源目录或有回执的新建目录才继续列举；不递归现有归档目录。核对全部 ID、父目录、名称、类型、字节数和 SHA1，未参与当前写入的文件 mtime 精确核对；合法当前写入后的 mtime 观察值落库，目录 mtime 忽略。成功响应后自动改名、未知条目、内容或位置变化均停止 NEEDS_REVIEW，不撤回、不清理。

取消请求持久化在 `cancel_requested`，重复取消幂等；只在写入之间生效；正在进行的请求先完成回执落库与全事实核验，再记 CANCELLED。崩溃后单文件 move/rename 可通过完整、精确效果转 VERIFIED，禁止重新派发；没有新建 ID 回执时不能从同名目录猜测归属，必须停 NEEDS_REVIEW。未知结果即使树暂时未变，也不自动重发。明确拒绝并且完整树未变才记 FAILED；明确 429 立即记 REFUSED + PAUSED_RATE_LIMIT，等待共享冷却结束和显式恢复，恢复先核对完整树再重置本步。取消、异常均保留已完成进度和原始杂项。配额/凭据等待后、HTTP 发出前再次核对取消与开关；明确未发送的派发可核对完整树后退回待执行，取消记 CANCELLED，开关关闭记 NEEDS_REVIEW/admission_denied。任何可能已发送的超时或丢失响应禁止走该退回路径。

离线入口仅在 `test-hooks` 下存在：`prepare_offline` 消费预演，`resume_offline` 显式运行或恢复，取消使用 AtomicBool 与持久标记；不能通过正式恢复 API 将 OFFLINE 日志提升为 OPEN115。普通执行入口由 `organizer_write_enabled` 默认关闭；启动/恢复取规则和全局根会话锁后才受理，锁保持到后台工作器停止，服务关闭拒绝新工作并保留日志。环境检查要求 auth/poll/api 全部是无凭据、无额外路径/query/fragment 的 HTTP 数字 IPv4 回环地址，拒绝正式主机、DNS localhost 和重定向。测试仅运行于独立临时 PG18 与本机 Wiremock，不部署服务、不迁移生产库、不发送真实网盘写请求、不触发同步。

可用纯 core 样本命令生成不绑定执行的预演（零 HTTP/DB）：

```bash
cargo run -q -p vane-organizer --example organizer_preview < sample.json
```

输入为 `{config,entries,existing_target_names}`，最多 2 MiB；目标占用列表必须由调用方提供。两组真实文件的已有元数据试跑与可编辑的纯数字编号示例见[样本结果](history/validation/inbox-organizer-sample-preview.md)。

2026-12-06 离线执行器验证：新增 7 个 core 用例与 6 个写驱动/环境门禁用例；fmt、全 Workspace Clippy（-D warnings）及默认 Rust 测试 440 项通过。独立临时 PG18 的完整 pg_admin 104 项通过，随后新增并单独通过下载子目录/未知目录的 1 项回归，合计覆盖 10 个执行器用例。执行器验证包含 KEEP/自定义正则、取消、两种崩溃断点、未知写结果不重发、新建 ID 回执、自动改名、内容变化、429、规则变更、CAS、摘要篡改、重复启动、锁和删除记录保护；全部上游为 Wiremock 或 StorageDriver Mock。

`organizer-probe` 构建的 Workspace Clippy 和 446 项默认测试通过，11 项诊断 PG 用例通过。Web typecheck/lint/build 及 14 项离线 Playwright 通过；现有单 bundle 超过 500 kB 的提示仍存在。日志分别保存在本机 `target/organizer-execution-*.log`，没有构建或部署新的服务镜像、执行生产迁移、开启正式写执行或触发 PATH_TRIGGER。临时 PG18 结束后清理，仅保留日志和样本产物。


## 执行查询、取消与恢复接口（2026-12-07 候选）

| 接口 | 契约 |
| --- | --- |
| GET `/api/v1/organizer/executions?rule_id=<uuid>` | 返回 `{executions}`，最近 50 次执行；每条包含重建的 commands、steps、环境、状态、字符串 revision、failure、cancel_requested 和 write_enabled |
| GET `/api/v1/organizer/executions/{id}` | 当前持久化执行记录，零上游请求；RUNNING 不单独证明工作器仍在运行 |
| POST `/api/v1/organizer/executions/{id}/cancel` | 请求体 `{}`，未知字段拒绝；200 返回记录，cancel_requested 持久化；开关关闭仍可取消 |
| POST `/api/v1/organizer/executions/{id}/resume` | 请求体 `{}`，只接受 OPEN115 环境且开关开放；取得原规则/根锁后保存恢复控制请求、清取消标记并受理 202；COMPLETED/FAILED 及 R3 已显式终止的执行不恢复，锁忙返回 409 |
| GET `/api/v1/organizer/executions/{id}/audit?after_revision=-1&limit=50` | 状态审计按 revision 升序，limit=1..100，after_revision>=-1；返回 checkpoints、最近 100 条 controls 及字符串 next_revision，可用于下一页 |

每个 journal CAS 与一个审计检查点在同一短事务提交。初始检查点保存完整初始快照；后续记录单步变化的前后值、failure、状态、摘要和时间，不反复复制整棵 baseline。取消与恢复控制请求单独记录，不伪造领域状态变化。迁移 0021 对已有 OFFLINE 日志只回填当前快照，无法重建旧修订历史。进程重启不自动继续整理写入；管理员检查原 execution ID 后显式恢复，未知 mkdir ID 必须人工核对并保持 NEEDS_REVIEW，不能删日志或新建执行来绕过。

`VANE_ORGANIZER_WRITE_ENABLED` / TOML `organizer_write_enabled` 为严格布尔值，默认 false。TOML 可 SIGHUP 重载；环境变量覆盖来自当前进程，更改 Docker 环境需重建容器。关闭只阻止后续写派发，已开始的请求仍需回执落库与事实核验；不要用强杀替代正常取消。

2026-12-07 执行入口与控制台候选验证见[KEEP 验收记录](history/acceptance/inbox-organizer-acceptance.md)：早期 Rust 442 项默认测试、PG18 管理台 108 项及补充配额取消用例、前端当时 15 项离线回归通过；最终门禁及指定样本的完整真实 KEEP/同步通过情况以同一验收记录为准。

## 完成后的同步交接

R2 本地原型（迁移 0024）已将新完成目录接入[统一持久入库请求](library-requests.md#整理完成交接r2)。原迁移 0022 的完成证据和逐目录捕获审计继续保留，独立整理派发器已由 library Worker 替换；当前进度和验证见[项目状态](status.md)。原调度与真实样本记录属于[实现基线](reference/architecture-baseline.md)，不作为本轮新代码验收结果。

最后一次 VERIFIED 将执行置为 COMPLETED 时，在同一个短事务保存完成规则、归档目录、交接审计及匹配目录的 library 请求。插入失败使状态和审计一起回滚。取消、部分失败和未知效果不产生完成记录，原 journal 持续保护恢复依据，旧 COMPLETED 不回填。

OPEN115 且 auto_trigger_sync=true 时，只从同账号任务按组件边界选择唯一最长根；保存任务、账号、根 ID/path、配置代次、策略摘要、相对路径及新建目录 ID。停用任务可以捕获为等待，派发不得 force。无匹配记 NO_MATCH；歧义、范围非法或目标等于任务根记 NEEDS_REVIEW；OFFLINE 或关闭自动同步记 SKIPPED。未获得受检绑定的目录不自动重选任务。

library 请求 UUID 与交接 UUID、固定 sync run ID 相同；一请求只拥有一个逻辑运行。统一工作器每 2 秒有界领取 16 项。首次预约精确复核目录直接条目和归档/任务祖先身份；恢复原运行允许正常的新条目，但仍核验原 ID 和路径。同路径替代目录、绑定或策略改变转复核，原运行关联保持不变；忙碌、冷却、停用或退出使已持久请求等待。

整理准入持有受影响任务的 SyncTask 锁，并持久保存冻结的归档范围。进程中断、部分失败或取消后，对应 library 仍保持待核对占用；后来新增的重叠任务也受约束。已核验完成与统一交接提交后才释放业务占用，事件/手动同步不会把正在整理的目录提前物化。R3 迁移 0026 已增加[无在途执行的显式终止](organizer-disposition.md)，保留原记录、关闭恢复并解除该执行占用；普通取消继续保护。R3 第八批增加[未知写入只读核验与人工终止](organizer-disposition.md#未知写入的只读核验与处置)，默认核对完整动作前后布局；move/rename 另支持[原文件当前位置](organizer-disposition.md#原文件的当前位置核验)的有限扫描范围受检确认。只有管理员明确接受受检观察后才解除占用，超出范围或核验不完整仍保护。

管理身份只读 `GET /api/v1/organizer/executions/{id}/sync?after_step=-1&limit=50` 返回 `{captured,items,next_step}`。每项保留 directory、task、交接 status/issue_code、固定 sync_run，并增加 `library_request` 的 state/issue/cancel_requested。分页范围和身份约束保持原契约。整理完成与入库完成分别显示，入库失败不改写远端完成事实。对已完成的整理，入库请求失败或同步运行异常中止时在对应目录下提示无需重复归档。请求成功后仍需按输出确认媒体库收录。

已有关联的任务、完成记录和运行受到 RESTRICT 外键及历史保留保护。真实部署和旧待处理交接转换须另行明确切换范围，本轮没有执行生产切换。

## 准入容量

R3 已接入[整理等待与未决记录上限](resource-admission.md#整理准入和恢复)。计划扫描、执行与显式恢复共享有界并发；等待满额或超时明确拒绝，未创建记录不返回 202。新建 journal 与未决上限在事务内原子检查，取消不解除未知副作用保护，重启不自动继续云端写入。

## 电影和片商预设

Web 新建规则默认选择「电影多版本」，可直接切换「剧集 / 动漫」。高级模板与自定义改名步骤默认折叠。内置试跑样本随电影和剧集切换，手填后保留。已有规则继续使用已保存的步骤，需重新选择模板并保存才会更新。

预演逐文件对照收件箱相对路径和预计归档路径，包含作品目录、季目录与字幕。可全选当前计划中状态为 READY 且在后端允许执行清单内的项，也可清空选择。切换预演记录后重新选择。选择不会触发写入，执行仍需 KEEP、写入开关、有效计划与确认。

「电影多版本」从视频名提取片名和四位年份，支持点、下划线和空格分隔。示例 `Film.2024.2160p.DV.CD02.mkv` 生成 `Film (2024)/Film (2024) - 2160p DV-pt2.mkv`。保留已识别的剪辑版、画质、来源标签及顺序，年份后的 Original 省略，未知后缀交由预演提示。文件夹内不同版本需有不同基名。

电影和剧集模板可去除末尾编码及紧随的发布组，再去除尾部音轨标记。例如 `Film.2024.2160p.WEB-DL.DDP5.1.H.265-Team.mkv` 生成 `Film (2024)/Film (2024) - 2160p WEB-DL.mkv`。剧集可去除季集号后的已知画质和来源标记。仅编码不同导致重名、无法识别的后缀或连写多集号均需人工核对。

「片商日期」将 `Studio.2025.01.01.Title.mp4` 整理为 `Studio/Studio - 2025-01-01 - Title.mp4`，只校验年月日格式及月、日数字范围。两种预设均以视频名为准，不回退目录，保留既有验收设置。分别放在不同来源组却指向同一目标的条目仍按计划冲突处理。

## 分季与保留子目录

可选配置 `layout` 缺省为单层归档。选择「剧集 / 动漫」启用 `SEASONS`，文件名须以 ` - SxxExx` 结束（集号可为 2–4 位）。例如 `Show.2024.S1E2.mkv` 会归档至 `Show (2024)/Season 01/Show - S01E02.mkv`。多集或多季放在同一个剧名目录下，动漫与剧集可分别建规则。未标季集的文件需人工确认。

「原名直通」与「轻度清洗」使用 `PRESERVE`，清空命名方案并关闭 AI，保留体积门槛。仅归档来源文件夹内的合格视频及同级精确绑定字幕，保留中间层级，不复制空目录。轻度清洗默认移除顶层目录名及视频名中的 .com@ 广告前缀。裸视频请放入文件夹再整理。所有模式仍遵守 KEEP 限制。

计划文件的 `directories` 为顶层归档目录以下的路径组件，空时省略。逐层检查组件、按目录检查重名。子目录创建命令的 `parent_step` 指向已验证的父目录创建步骤，`parent_id` 保留归档目标根 ID。未收到可信回执时停止。每个顶层归档目录只交接一次入库。

## 追加到已有作品

选择已有作品文件夹（例如 `/电影/Film (2024)`），在「命名与入库」打开「追加到已选作品目录」。仅适用于单层 KEEP 规则。更换目标时界面自动关闭追加。样本试跑可按行填写模拟已有文件，真实预演始终读取网盘。

- 可选 `append_folder` 必须精确匹配目标路径末段和预演作品名。已有目录须包含至少一份视频，各视频基名均须为作品名或以作品名加 ` - ` 开头，已有基名不能重复。不同来源组同时指向同一目录仍冲突。
- 预演拒绝移动时原名占用、改名后重名以及跨扩展名同基名。执行受理时核对目标列表，拒绝含子目录或缺 SHA1 的目标。此时绑定完整文件事实，后续每步复核。原文件不改名、不覆盖。
- 追加跳过建目录，移动与改名命令的 `directory_step` 为 null。移动使用规则已绑定的目标 ID。完成交接以首个移动步骤为索引，刷新原作品目录，仍要求该目录在同步任务根以下。

## 待处理中心

在日常规则的「待处理中心」打开最近预演，按来源名称、原因筛选，每页 25 项。列出预演跳过项和已就绪但受执行条件阻挡的条目。实际派发后的异常仍从执行历史核验。可修正命名的条目跳转到对应来源的编辑框，保存生成新预演。已消费或被替代的计划请重新扫描。保留子目录模式不接受命名候选。

- 「本次跳过」只隐藏当前列表条目，可批量恢复，离开列表后重置。不会修改已保存的计划或替用户勾选执行。
- 「隔离所选」按规则记录顶层来源 ID，目录内后续新增文件也随目录跳过。仍完整观察来源树，预演返回 `SKIP_ISOLATED`，不进入 AI、移动、改名或清理。文件始终留在原处。已离开收件箱的来源仍可按 ID 解除隔离。
- 规则返回 `rule_hash`。单独 PATCH 规则的 `isolation` 对象，传入 `rule_hash`、`source_ids` 字符串数组和 `isolate` 布尔值。新增隔离还需 `run_id`，服务端在规则锁内检查最近预演、绑定、资格和重复 ID。每条规则最多隔离 1024 项。
- 清单和修订号分别保存到配置的 `isolated_sources` 与 `isolation_revision`。每次变更都会更新规则摘要，解除隔离也不会恢复旧计划的执行资格。普通编辑须保留这两个字段。更换账号或来源目录前先解除隔离。修改后重新预演。
