# 功能与行为契约

[使用与排障](guide.md) · [部署与恢复](deployment.md)

## 管理会话

管理端通过 `GET /api/v1/session` 的 `X-Vane-Login` 区分 setup、password 和 token。前两种同源 PUT 提交密码，首次另带 `setup_code`，Argon2id 哈希保存在数据卷 `admin.phc`，重复提交初始化码无法重置密码。密码模式下可通过 `POST /api/v1/session/password`（需已鉴权会话与 CSRF）验证旧密码并在线改密，改密会立即撤销所有旧浏览器会话并为当前页面签发新会话；忘记密码时仅允许在宿主机离线执行 `vane reset-password` 清除普通文件 `admin.phc` 后使用 `VANE_SETUP_CODE` 重设。固定令牌模式用 POST 交换会话。CLI 和独立 proxy 使用各自凭据。

- 浏览器使用 `X-Vane-Client: browser` 和仅限本主机、HttpOnly、SameSite=Strict、路径 `/api/v1` 的 Cookie，HTTPS 加 Secure。写请求核对 Origin 与 `X-Vane-CSRF`，nonce 只存内存。显式错误 Bearer 不回落 Cookie。TLS 反代须保留含端口的 Host。
- 会话最多 256 个，绝对有效 12 小时、空闲 2 小时。GET 恢复，DELETE 注销，401 结束会话，临时网络错误允许重试。服务重启或管理令牌轮换撤销旧会话。媒体代理过滤管理 Cookie、CSRF、浏览器标记和对应响应 Cookie。普通转发双向去除固定逐跳头及所有 `Connection` 指定的字段，已验证的 WebSocket 握手单独处理。
- Cookie 不授权指标、任务专用 Webhook 或内部节点接口。旧 `/api/v1/sync/trigger-path` 返回 410。管理响应禁止缓存。大 ID、版本和大整数计数以字符串传递。
- 在「系统设置 → 安全与密码」或 `GET/POST /api/v1/api-keys`、`DELETE /api/v1/api-keys/{id}` 可签发与吊销分域持久化 API 密钥（`vane_key_<64 hex>`，数据库仅保存 BLAKE3 摘要、创建时一次性返回明文）。支持 `offline_download`（云下载与任务查询）、`metrics`（`/metrics` 与 `/healthz`）与 `admin`（管理 API 与 `vane admin` CLI，但不可修改管理密码或管理 API 密钥），使密码模式也能按最小权限接入油猴脚本、Prometheus 和 CLI。

## 账号与资源

新授权使用全局保存的 115 App ID，进行中的会话固定原 App ID。仅 OpenAPI 授权、一次扫码双凭据、单独更新事件 Cookie 分开处理。账号按实际 UID 校验，昵称不能用于合并。新账号须取得有效 OpenAPI 凭据，同账号双凭据分别加密并原子保存。凭据及扫码票据不入日志或浏览器存储。

用 `POST /api/v1/accounts/115/combined-auth` 创建会话。在该路径后追加 `/{session}`，用 GET 查询或 DELETE 取消，POST 到 `/{session}/retry` 显式重试。未配置 App ID 或同目标冲突返回 409，保存中不能取消。每进程至多 32 个会话，满时 429。总期限 10 分钟，首次扫码最多 4 分钟。部分完成可在原会话重试，总计最多 3 次尝试。

- 刷新按账号互斥，发送前复核版本，结果经版本比较写入；数据库短暂失败时在进程内存中缓冲新凭据并重试落库，遇到版本冲突时采纳胜出版本。Cookie 失效仅停用依赖它的事件功能。账号停用、换代或冷却后，排队的旧请求须重新核对身份和资格。
- 播放、同步、整理、预热、授权、重试和附属文件读取共用发送限额。真实 429 写入对应账号冷却，播放限流也暂停该账号后台任务。重启沿用持久期限和降速因子，分钟与小时计数重新开始。播放队列最多 32 个请求，最长等待 3 秒。后台队列最多 128 个，最长等待 30 秒。
- 控制台的 `resources`、`notifications`、`playback_rules`、`direct_link_rewrites`、`retention` 按组覆盖启动配置。`PUT /api/v1/settings/policies/{group}` 提交 `expected_version` 与 `value`，DELETE 恢复已加载的启动配置。资源可由 TOML `[resources]` 或 `VANE_RESOURCES` JSON 配置。下表是 Vane 的默认预算，未测得上游服务的固定限额。

| 字段 | 默认值 | 范围及含义 |
| --- | --- | --- |
| `cloud_qps` | 8 | 0.01–100，所有账号共享的全部网盘 HTTP 请求上限，次/秒 |
| `playback_reserve` | 0.35 | 0.35–0.90，后台最多使用总速率的 `1-reserve`，播放仍受总速率约束 |
| `read_qps` | 2 | 0.01–100，列表、详情、目录链、账号资料与云下载查询，次/秒 |
| `downurl_qps` | 4 | 0.01–100，获取直链，次/秒 |
| `write_qps` | 1 | 0.01–100，整理及云下载的写入请求，次/秒 |
| `auth_qps` | 2 | 0.01–100，扫码、轮询、确认、交换 Token 和刷新 Token，次/秒 |
| `event_qps` | 0.2 | 0.01–100，Cookie 事件与当前位置查询，次/秒 |
| `content_qps` | 2 | 0.01–100，Vane 发起的附属文件 CDN 下载，次/秒 |
| `cloud_background_in_flight` | 4 | 1–16，后台网盘请求在途数 |
| `cloud_playback_in_flight` | 2 | 1–16，播放网盘请求的独立在途数 |
| `sync_running` | 2 | 1–16，同步、目录观察、事件入库、修复与删除复核的共享并发 |
| `organizer_running` | 1 | 1–16，整理计划扫描、执行和显式恢复的共享并发 |
| `organizer_waiting` | 8 | 0–64，整理 HTTP 准入等待数，0 表示忙时立即拒绝 |
| `organizer_wait_secs` | 10 | 1–30，整理 HTTP 最长准入等待秒数 |
| `organizer_unfinished` | 32 | 1–1024，数据库中未完成、未显式终止的整理执行上限 |
| `prewarm_running` | 2 | 1–16，实际预热步骤并发 |
| `refresh_running` | 1 | 1–16，实际刷库批次并发 |

### 云下载

`/api/v1/accounts/{id}/offline-tasks` 按账号分页。POST 接受 `urls` 和 `wp_path_id`，默认根 `"0"`。单次 1–115 条不重复的 HTTP(S)、FTP、magnet 或 ed2k 链接，每条至多 4096 字节，合计 128 KiB。任务标识独立校验 32–40 位十六进制。按标识删除或清空完成、失败任务只移除记录。列表不回显来源链接，缓存按账号与凭据版本隔离。明确鉴权拒绝可刷新后重放一次，超时、5xx、重定向和协议异常先核对原任务。下载完成后由事件或增量发现。

## 入库请求

| 来源 | 范围与行为 |
| --- | --- |
| 手动或 CLI | FULL 显式选根或相对子目录，INCREMENTAL 不接受目录。只新增或更新 |
| 外部工具 | [任务专用凭据和稳定幂等键](guide.md#外部触发)，只接受任务根下的子目录。凭据间不能互查或取消 |
| 整理完成 | 按完成事实交接固定归档目录，入库失败单独处理 |
| 周期增量 | 只使用 `incremental_cron_expr`，按水位补充近期文件，不证明缺失 |
| 事件 | 提示批次定点核对，保留同秒不同 ID，重叠回看。事件历史会改变或消失，恢复可能无事件，成功处理不消除覆盖缺口 |
| 目录轮转 | 固定单层目录做核对，只有显式 reconcile 才可能进入清理判断 |

请求固定账号、任务根、目录 ID、相对路径、配置代次与动作。请求与逻辑运行共用 UUID，202 表示已受理。每页观察、暂存和检查点同事务。忙碌或冷却等待原请求，不能接管别的暂停运行。子树按原 ID 和当前祖先链核验，身份变化转 `needs_review`。中断的列举或物化不推进完整水位。

任务列表的 `summary.active_run` 只在运行或冷却暂停时提供 `id`、`run_seq`、`mode`、`status`、`cancel_requested`、`started_at`。空闲或已结束时为 `null`。停止操作按运行 ID 提交，统计与失败目录数由运行详情提供。

管理端用 `POST /api/v1/sync-tasks/{id}/run` 触发，从 `GET /api/v1/sync-tasks/{id}/library-requests` 查询，按游标每页最多 100 条。失败或取消且已结算的请求可保留原目标和选项，用新键重试。取消只停止后续工作。停用可恢复，DELETE 退役永久拒绝新工作，保留身份、根、登记、审计和未知占用。运行历史保留天数 0–36500、每任务条数 0–10000000，0 关闭相应限制，未决或被引用的证据受保护。

增量计划使用 UTC，支持 5、6、7 段 Cron。无水位也只扫近期，最多 20 页。事件默认每 60 秒从头回看 24 小时，最多 10 页、每页 100 条，连续页间隔至少 5.1 秒。截断保留已读前缀，不推进完整成功点。按当前对象位置与祖先 ID 确定范围，文件查父目录一层，目录变化查子树，根事件只查根层。单批最多 20 页、256 个目录，超限提示手动核对。

### 过滤与预演

`sync_options` 默认不过滤名称，视频至少 10 MiB，下载 NFO、字幕和图片。排除项按单个名称匹配，忽略大小写，`*` 任意序列，`?` 一个 Unicode 字符。目录与文件各限 64 条，每条 128 字符。体积 0–1 TiB。PATCH 省略整组保留原值，提交组则整体替换，遗漏字段回默认。目录检查所有祖先。排除或关掉下载不会删除已有产物。样例试跑只计算草稿，不扫描或写入。

## 受管文件与多目标输出

- 内容权限相同可共享输出。隔离时用 `POST /api/v1/sync-tasks` 的 `source_task_id` 关联未退役主任务。账号、网盘根 ID 和路径必须一致，成组后锁定。独立目录不相等、不嵌套，新输出不继承媒体绑定，Web 默认关闭附属下载。只给各实例只读挂载获准目录。
- 目录浏览仅列已有的 `/media` 子目录，不跟随链接；控制台支持通过 `POST /api/v1/output-directories` 在已挂载的 `/media` 下安全新建单级子目录（拒绝穿越、符号链接及同名覆盖），全新空 `/media` 挂载在容器首次启动时亦会自动初始化 `Movies`/`TV`。主任务、新输出和换根都要求目录已存在，保存设备号与 inode。核对所有已登记根，包括退役任务。路径重叠、同一物理目录、已有根离线或身份不明均拒绝登记。运行、修复、审批与自检只使用匹配的目录句柄，身份缺失或变化时停止该处操作，按[恢复顺序](deployment.md#恢复顺序)重新确认。设备号和 inode 不能识别复用同一编号的对象或根内部的嵌套挂载，仍须人工核对。新绑定后对来源执行完整扫描，逐目标核对引用。
- 来源统一安排定时增量，分发本次列举的正向视频。各目标独立过滤、加锁、写入、登记和刷新。即使异步等待被取消，已派发的磁盘操作也持有目标任务锁和工作许可直到线程退出该操作，期间目标自检返回忙。目标忙、输出挂载暂时不可用或发生瞬态 I/O 失败时跳过、告警并持久记录待补偿标记（`needs_output_catchup`）；普通增量分发成功不清除已有补偿标记，由调度器在确认目标输出根可达且无未结算入库请求时通过持久 `library_requests` 管线自动受理一次根路径 `FULL` / `Upsert` 补偿请求并接管清除标记（只增不删、不推进子输出增量水位、自动支持 429 冷却恢复与任务详情可观测/可重试，仍保留手动补扫入口）。文件占用冲突与配置异常保留人工处理，不进入自动补偿循环。分发不推进目标水位或传递清理资格。修复和目录核对各自列举。
- 文件操作先核对登记、路径占用、行版本和强指纹，持久记录写前意向。只按受管身份处理，不凭文件名、同名或临时前缀认领。

创建和移动时保留目录中所有已有的 `.vane.tmp.*` 文件，包括符合随机命名格式的文件。前缀不能证明归属。崩溃残留需停写后人工核对，历史统计字段 `temp_files_swept` 保留，新运行不再累计。

写入在输出目录下建立随机命名的私有暂存目录。更新以原子交换保留被换出的对象，删除先移入暂存目录，二者均复核实际移出的内容。移动到新路径后也复核内容。冲突时只尝试无覆盖还原，原位置再次被占用时保留冲突对象并报错。更新要求文件系统支持原子交换，失败时不会降级为覆盖式重命名。异常中断可能留下暂存目录，须停写后核对原路径和暂存副本。

输出目录应由 Vane 独占写入，媒体服务器只读挂载。上述保护不能隔离同一身份直接操作暂存目录、持有旧文件句柄持续写入等情形。

### 输出目录自检

「输出与绑定」按目录调用 `POST /api/v1/sync-tasks/{id}/diagnostics/filesystem`。请求中的 `expected_local_root` 只核对页面所见路径。服务端在任务锁内读取已保存的路径。任务忙、已退役或路径已变更时返回 `WARN`，不执行写入。链路自检的 `filesystem` 项复用同一检查。

在输出根的随机私有目录中用临时样本执行正式创建、同步写入、读回、拒绝同名覆盖、原子替换及故意触发冲突后的还原。核对还原后的文件身份和内容，只清理能确认属于本次检查的样本和空目录。失败时报告具体操作和清理异常。结果仅适用于当次挂载，不改变同步开关、文件登记或删除资格。

### 受管 STRM 地址迁移

更换 NAS 地址（支持私有局域网 IPv4、Tailscale CGNAT、IPv6 ULA 或内网主机名/Docker 服务名）或内部解析端口后，可在「系统设置 → NAS 地址」通过异步作业接口 `POST /api/v1/settings/nas/strm-migration/jobs`（`dry_run: true` 先预览，`dry_run: false` 确认执行，可选按 `task_id` 限定单个任务；`GET /api/v1/settings/nas/strm-migration/jobs/latest` 查询实时任务与文件级进度，另保留同步接口 `POST /api/v1/settings/nas/strm-migration`；两类入口共享单任务运行互斥并纳入进程优雅停机追踪）批量将已有受管 `.strm` 改写为当前规范内部解析地址。

迁移按任务获取排他锁、受恢复保护约束、校验输出根 `(dev, ino)` 身份，使用 `dirfd` 与 `O_NOFOLLOW` 逐文件强指纹比对（仅接受当前基准或历史 `internal_base_aliases` 对应同文件 ID 的受管内容），经原子交换替换并遇并发异动自动还原；绝不创建缺失文件，也不覆盖非受管文件、人工改动项或符号链接，支持幂等重跑。

## 目录核对

轮转每 2 秒最多检查 32 个任务，按上次尝试时间分配，每任务至多一个活动轮转请求。受限范围内分页完整、身份和配置一致才算完整观察。原对象重新出现清除其缺失进度，策略或绑定变化重新计时。

1. 仅受管 STRM 和附属文件可能清理。至少两次独立完整观察，距首次缺失至少 24 小时，原任务要求更高时按其配置。同一运行接续不累加。
2. 消失目录只核对原快照中的已知成员。每个父请求至多 100 个候选子树、50000 个成员，每片至多查 4 个 ID。全组均获确定缺失才能继续。存在、未知、截断或身份变化都保留。
3. 视频和附属文件预算分别计算，超限整批冻结。审批只增加预算，不能跳过复核。每窗最多 100 项。移除前重查账号、绑定、恢复保护、整理占用、原对象及子树根、版本、路径和强指纹。
4. **115 仍未证明不可见与删除能可靠区分，实际自动清理关闭。** `430004`、空数据、404、无权限、仅有事件或 SHA1 未命中均不授予删除资格。禁止删除网盘源文件或非受管本地文件。

## 整理归档

收件箱、目标和杂项回收目录以非根十进制 ID 和实际祖先链绑定，彼此不能重叠。收件箱不能与其他收件箱或同账号同步根重叠，停用任务也计算在内。观察上限 8 层、10000 项、512 页，每页 200 项。截断或目标占用不能自动执行。

### 命名与追加

规则先对目录和文件基名分别应用正则，见[数字命名示例](examples/inbox-organizer-numeric-pipeline.json)。同组目标文件夹须一致，名称不能冲突。可在草稿中统一文件夹或撤销，保存为新预演并重新核对，清空旧选择。

- 默认单层。SEASONS 按 ` - SxxExx` 归入 `Season 01` 等子目录。PRESERVE 保留来源文件夹层级和合格视频、同级精确绑定字幕，不复制空目录。原名直通和轻度清洗关闭 AI。
- 追加已有作品支持单层与 SEASONS 布局（需配合 `KEEP` 或 `MOVE_TO_TRASH_DIR`）。`append_folder` 须匹配目标末段和作品名。已有目录须含同作品视频（SEASONS 下允许作品根保留 `tvshow.nfo` 等非视频元数据并在 `Season XX` 子目录内匹配同剧集视频），不能含非 `Season XX` 子目录、缺 SHA1、跨扩展名同基名或移动前后重名。追加已有季目录直接复用原目录 ID，新季目录自动在作品根下创建，完成后统一按该作品目录交接入库。追加模式下同时支持后到独立字幕（裸字幕或纯字幕目录）按语言后缀匹配已有视频基名自动归位；目标无对应视频或已存在同名字幕时 fail-closed 跳过，不投放孤儿字幕、不覆盖已有文件。执行时绑定并反复核对原文件，不覆盖、不改名已有项。
- 剧集库整库自动追更（`merge_existing_folders: true`）适用于 `SEASONS` 布局且目标为剧集库根目录（如 `/Series`、不设 `append_folder`，配合 `KEEP` 或 `MOVE_TO_TRASH_DIR`）：预演仅按收件箱命中的作品名按需观察对应已有剧集目录（不扫描库内其他无关剧集）。新剧集自动创建作品与季目录，已有连载剧的新集数、新季目录及后到字幕（无年份字幕仅在库内唯一匹配时归位）按与 `append_folder` 同等的 fail-closed 规则安全追加，完成后逐剧集目录交接入库。
- AI 默认关闭。仅手动预演或显式重试可在规则无法确定命名时调用指定服务版本。不能解决权限、冲突、目录不完整或字幕归属。模型仅提取有原文依据的字段，本地渲染模板并复核。服务失效转人工，不改投其他接口。
- AI 接口默认仅允许回环 IP、私网 IPv4 或唯一本地 IPv6。域名、localhost 和容器名也须显式允许外部调用。仅发送必要名称，禁用系统代理和重定向。显式测试使用合成样本。`json_schema` 默认严格模式，`json_object` 可选，两者都须本地严格校验。

### 执行与核验

[全局整理写入](deployment.md#可选的收件箱整理写入)默认关闭。手动、自动与恢复写入都受约束。规则默认手动，`check_minutes` 为 5–1440 分钟，每轮最多选择 16 条到期规则，重启后错过的周期只查一次。定时检查不调用 AI。

自动移动和改名另须满足以下条件。

- 规则显式保存 `auto_execute=true`，配置了检查间隔，使用 KEEP 且关闭 AI 兜底。
- 连续两次到期扫描完整且计划摘要一致，包含规则绑定、来源条目与已占用目标名。规则更新、扫描中断或检查时写入关闭都会清除此前的稳定性依据。
- 至少一个可执行项。除隔离项外全部就绪，任一冲突或命名失败均保留预演供人工处理。
- 该规则无尚未处置的未完成执行。取得执行锁后再次检查，并按现有执行流程复核基线和写入许可。限流暂停、未知结果或重启均不会自动恢复旧执行。归档后沿用规则的入库交接与媒体刷新。

执行只消费一次完整预演中的 READY 选择，支持 `KEEP`（保留原目录杂项）与 `MOVE_TO_TRASH_DIR`（显式配置独立 `trash_dir_id` 后将残余杂项移入回收目录，不调用永久删除接口，也不允许自动执行）。视频与绑定字幕（SRT/ASS/SSA/VTT/SUB/SUP/IDX）保留扩展名及大小写，须有有效大小与 SHA1。多视频不猜字幕归属。按已验证的父步骤逐级建目录、移动、改名，逐步记录日志并核对真实 ID、位置与内容。全部成功后每个顶层目录交接一次入库。

- 取消保留已完成效果和占用，恢复沿用原执行 ID。未知写入暂停并阻止重发，需人工核对网盘实际状态后通过 `abandon_remaining` 显式终止剩余步骤（不撤销远端效果或生成完整交接）。

## 媒体刷新与预热

在「连接管理 → 媒体服务器」保存配置后测试并读取库。路径映射只转换名称，不传文件。刷新按任务与实例合并，发送前复核启用状态和库绑定。Emby 按库递归刷新，Jellyfin 仅明确空视频库时扩大为发现扫描。刷新回执以发送前时间划界，无法确认结果时先核对，不能直接报告收录。

预热直接调用绑定媒体服务器。按任务保存进度，刷新受理后至少等待 30 秒再查发现，逐页匹配受管路径与媒体源。播放活跃时让步，探测前写入下次期限。只向缺轨源发 `PlaybackInfo`，再独立 GET 确认轨道。绑定或策略变化停止后续操作。启用自动预热不回扫旧库。启用 NFO Saver 时媒体服务器可能改写 NFO。

## 播放与隔离

客户端使用播放入口，媒体服务器探测和转码通过内部解析入口。客户端取链须核对节点、实例、用户条目、任务绑定和当前受管对象。Emby 按集合、Jellyfin 按单条验证可见性，管理员 API Key 不作用户身份。无令牌拒绝，鉴权失败时不得直接透传原始取流请求。客户端 Direct Play 默认单跳 302，取链透传播放器 UA。转码、HLS、本地版本、外部 STRM 和字幕按原协议回源。

受管直放与下载在条目和任务检查后，按媒体服务器方言用客户端令牌核对当前用户策略（Jellyfin 请求 `GET /Users/Me` 并统一使用 `Authorization: MediaBrowser Token="..."` 认证头以兼容 10.10.x 与 12.x；Emby 4.9.5.0 不提供 `/Users/Me`，改用进程随机密钥派生的每令牌 `DeviceId` 请求 `GET /emby/Sessions?DeviceId=...` 解析权威 `UserId` 并拒绝无用户的服务器 API Key，再查 `GET /emby/Users/{id}` 并核对 `Id` 一致）。两者均要求有效用户 ID、`Policy.IsDisabled=false`，播放要求 `EnableMediaPlayback=true`，下载要求 `EnableContentDownloading=true`。有效活跃策略按路由、实例和令牌摘要短时缓存（不超过 30 秒且受 `auth_ttl` 约束），减少连续 Range/拖动请求的重复上游回源；禁用状态、无权限、401/403/404 与 5xx 永不缓存，收到拒绝或配置重载立即淘汰缓存，拒绝同时拦截同动作并发迟到的许可。已返回的 CDN 链接仍由源站控制有效期。上述策略及 30 秒禁用生效窗口已在隔离容器的 Emby 4.9.5.0 与 Jellyfin 10.10.7 实测通过（详见源码仓库 `docs/api/emby.md` 与 `docs/api/jellyfin.md`）；Jellyfin 12.4.0 已实测通过 `Authorization: MediaBrowser Token="..."` 读库与条目查询，用户令牌分权与客户端播放链路仍待实机验证。

内部解析入口默认复用 `:10032` 管理端口挂载 `/p/{driver}/{segment}`，无需额外开放第三个端口（如需彻底隔离端口，可设置 `VANE_RESOLVER_LISTEN` 或 `VANE_RESOLVER_ENABLED=true` 单独启用 `:20000`）。挂载在管理端口上的 `/p/` 默认仅放行私网/回环直连来源，拒绝公网 IP 及未配置 `trusted_proxy_hops` 时的反代转发头（`X-Forwarded-For`/`Forwarded`/`CF-Connecting-IP`/`True-Client-IP`），除非显式匹配该服务器的 `resolver_allow_cidrs`。在 `strict` 隔离模式下：当仅存在 1 个已启用媒体服务器且未配置 `resolver_host` 与 `resolver_allow_cidrs` 时，自动默认匹配该单实例，免去单机 NAS 手动填写 CIDR；一旦存在多个已启用实例或配置了显式 Host / CIDR 规则，仍严格按匹配规则 fail-closed。

条目可见性按路由、实例、用户令牌摘要和条目隔离，默认有效 45 秒。重查收到 401、403、404 或条目不可见时撤销该键的许可，较早发出的查询不得迟到恢复。上游 5xx 使本次请求失败，不续期也不撤销未到期的许可。

可见性与该用户可选的整组媒体源一起更新，任一到期即重查。显式版本未命中时重查，仍未列出则返回 404。未指定版本时优先选首个受管源。共享的 `PlaybackInfo` 播放提示只影响调度优先级，不能用于选源或授权。

只有 `/embywebsocket` 和 `/socket` 的 HTTP/1.1 GET 完整 WebSocket 握手可升级。直放、下载、HEAD 和预检不受升级头影响。上游拒绝握手时保留 4xx、5xx 响应，普通成功响应不能充当升级。

条目可见性、用户身份和 `PlaybackInfo` 每次上游请求从发送到读完共用 30 秒期限。普通透传仅限制等待首响应，WebSocket 仅限制握手，均为 30 秒。超时返回 502，已开始的流和已升级会话不受此期限限制。

缓冲响应按实收字节逐块计量，条目上限 4 MiB，用户身份 256 KiB，`PlaybackInfo` 8 MiB。已知超限可提前拒绝，超限返回 502，不解析、不写缓存。入站 `PlaybackInfo` 请求体另限 4 MiB。流式回源不套用缓冲上限。

每个 proxy 有独立 NodeId、随机凭据及显式媒体实例集合。NodeId 为 1–64 个 ASCII 字母、数字、点、横线或下划线。数据库仅保存 BLAKE3 凭据摘要，创建和轮换响应一次性返回明文并设置 `Cache-Control: no-store`。scope 最多 256 个不同实例 ID，空 scope 表示没有内容授权。

| 方法与路径 | body 与结果 |
| --- | --- |
| `GET /api/v1/proxy-grants` | 管理身份，返回 node_id、enabled、generation、server_ids，不返回凭据或摘要 |
| `POST /api/v1/proxy-grants` | `{"node_id":"edge-a","server_ids":["<Emby UUID>"]}`，201 返回一次性 token 和 generation=1 |
| `PUT /api/v1/proxy-grants/{node}` | `{"generation":1,"enabled":true,"server_ids":["<UUID>"]}`，204 替换授权并递增 generation，停用使用 enabled=false |
| `POST /api/v1/proxy-grants/{node}/rotate` | `{"generation":2}`，200 返回新 token 和新 generation，旧 token 立即失效 |

这些接口使用已有管理 Token 或管理会话/CSRF，并已在控制台「系统设置 → 运维工具 → 服务与代理节点」提供完整的创建、编辑、停用与令牌轮换界面。修改或轮换的 generation 不匹配返回 409，防止两个编辑者相互覆盖。停用保留身份和范围，重新启用仍需当前 generation。节点注册总量上限 1024。

在 proxy 配置 `VANE_NODE_ID`、`VANE_SIDECAR_TOKEN` 和 `VANE_CORE_URL`。内部请求要求唯一节点 Bearer 和 `X-Vane-Node-Id` 同时匹配。节点快照强制 strict，按获准实例和绑定根过滤，304 也重新鉴权。探测须有可信媒体来源。撤权、轮换或解绑后旧快照与缓存不能扩大访问，数据库不可用返回 503。

### 分流规则

`VANE_PLAYBACK_RULES` 为有序 JSON 数组，最多 64 条，每类条件最多 64 值，首条匹配生效。类别间 AND、同类 OR，空条件全匹配。`clients` 忽略大小写精确匹配，`user_agents` 忽略大小写子串，`user_ids` 精确匹配，`source_cidrs` 支持 IPv4/IPv6。用户身份查 `/Users/Me`，不得相信自报 ID。动作 `redirect` 或 `origin` 只能在授权后执行。

`VANE_DIRECT_LINK_REWRITES` 最多 32 个唯一 `from_host`，仅匹配完整域名。`to_base` 为 HTTP(S)，可带路径前缀，禁止用户信息、查询和片段。保留签名路径、查询和 UA，无法绕过出口限制。

## 通知

设置 `VANE_ALERT_WEBHOOK_URL`、`VANE_ALERT_FORMAT` 和可选 `VANE_ALERT_RECIPIENT`，或在系统设置中保存覆盖再测试。覆盖加密存储，URL 与收件人省略保留、null 清除，响应不返回明文。出站通知和入站定点 Webhook 凭据相互独立。

| 格式 | 完整接收地址示例（占位值） | 收件人 | 成功回执 |
| --- | --- | --- | --- |
| `webhook`（默认） | 自己的 HTTP(S) JSON 接收器 | 不使用 | HTTP 2xx |
| `telegram` | `https://api.telegram.org/bot<TOKEN>/sendMessage` | 必填 chat_id，支持负数群 ID | `ok: true` |
| `feishu` | 飞书自定义机器人的完整 webhook | 不使用 | `code: 0` 或旧 `StatusCode: 0` |
| `wecom` | 企业微信群机器人的完整 webhook | 不使用 | `errcode: 0` |
| `dingtalk` | 钉钉自定义机器人的完整 webhook | 不使用 | `errcode: 0` |
| `bark` | `https://api.day.app/push` 或自建服务 `/push` | device_key | `code: 200` |
| `gotify` | `https://gotify.example/message?token=<APP_TOKEN>` | 不使用 | 正整数 `id` |

启用运维通知后，对 OPEN115 整理执行按执行 ID 合并提醒。整理失败或待核对、同步无匹配任务或待核对、关联入库请求失败或待核对时发送 `organizer_needs_review`。已关闭处置的执行和离线演练不发送。已有未处理异常在开启通知后也会参与检查。

另可在「系统设置 → 通知」或通过 `VANE_ALERT_NOTIFY_SYNC_COMPLETED` / `VANE_ALERT_NOTIFY_ORGANIZER_COMPLETED` 按需开启日常正向完成通知（默认关闭）：同步运行实际发生增改删变动时发送 `sync_completed`（零变动扫描静默），真实 OPEN115 整理执行完成时发送 `organizer_completed`。正向通知同样只包含脱敏后的聚合计数与任务/执行标识，不发送目录路径、文件名、密钥或上游链接。

出站通知包含执行 ID、固定名称和处理提示，不发送目录、文件名与规则名称。入站定点入库 Webhook 与此渠道独立。每轮领取保留 15 分钟，临时故障在轮内最多发送三次。未获确认或进程中断后，租约到期且异常仍存在才可再次领取。接收端确认后同一执行抑制 24 小时。接收端可能收到重复消息，通知重试不会调用整理或入库接口。

`GET /api/v1/organizer/executions/{id}/sync` 的 `notifications_enabled` 表示本机已启用出站渠道。每页的 `notification` 均覆盖整次执行，包含当前异常标志 `active`、累计领取轮次 `rounds`、最近领取时间 `last_attempt`、最早再次领取时间 `eligible_at` 和最近结果 `outcome`（未领取为空，领取后为 `sending`、`deferred`、`acknowledged`）。确认仅代表接收端回执，不能说明异常已修复。

## 恢复保护

暂停开关按用途区分为**日常维护暂停**（`mode = maintenance`）与**备份恢复保护**（`mode = recovery`），跨重启持久化（`GET /api/v1/recovery` 查询状态）。暂停期间均阻止后台同步派发、事件轮询、预热、自动清理、文件修复、删除批准与整理执行，不影响只读巡检、配置核对、取消操作、重新授权、在线改密及 API 密钥签发/吊销。

- **日常暂停与继续**：在线通过控制台「维护模式开关」调用 `POST /api/v1/recovery/pause`（或 `vane admin recovery pause`）进入 `maintenance` 暂停；通过 `POST /api/v1/recovery/resume`（或 `vane admin recovery resume`）恢复后台调度。日常继续只清除 `held`，**不**重新绑定本地目录 `(dev, ino)`、**不**清空 `library_missing`、**不**重置 `library_subtree_reviews`。若当前处于 `recovery` 恢复保护，在线 `pause` 不会将其降级，普通 `resume` 会返回 HTTP 409（`recovery_admission_required`）拒绝绕过。
- **备份恢复确认**：[隔离恢复](deployment.md#隔离恢复)前运行离线 `vane prepare-recovery` 进入 `recovery` 保护。管理员核对账号、挂载目录和任务状态后，通过控制台「确认恢复后台调度」（或 `POST /api/v1/recovery/admit` 提交 `{"acknowledge_current_state": true}` / `vane admin recovery admit`）解除暂停；维护期间如更换了硬盘或挂载点，也可显式使用该入口。解除时会原子重新绑定当前观察到的本地目录 `(dev, ino)` 并校验唯一性、清空派生的 `library_missing` 缺失进度并重置未归档子树核验，不改变整理写开关。
