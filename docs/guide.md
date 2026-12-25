# Vane 管理员手册

第一次使用时，先选一部能在网盘中访问的影片，走完入库和播放流程。已有网盘文件可以直接扫描。云下载、整理归档和 AI 命名均可跳过。115 自动清理尚未开放。

[安装](deployment.md) · [排查](#按现象排查) · [外部触发](#外部触发) · [管理 CLI](#管理-cli)

## 从空项目到第一部影片

按[安装指南](deployment.md#单文件-compose)启动服务，首次设密后打开首页。请使用新版本的专用空库和独立输出目录，保留项目卷和自动生成的文件密钥。

1. **添加网盘账号。** 首页点「添加网盘账号」，首次填写自己申请获批的 115 App ID。保存后自动生成二维码，已有配置会复用。页面建议账号名，如需修改可取消本次授权、改名后重新生成。默认勾选「开启事件同步」，一次扫码即可自动发现文件变化。取消勾选仍可播放、手动扫描、云下载和手动整理。同一 UID 已添加时，到原账号详情点「扫码更新登录」。
2. **新建同步目录。** 先浏览并选择一个小的网盘目录。页面建议同步名称和独立输出路径。保留建议时，保存会在已挂载的 `/media` 下新建一级子目录，遇到同名文件或目录会停止。若已准备好输出目录，请浏览选择或填写已有路径。选择整个网盘需另行确认。默认生成 STRM 并下载字幕。首次配置时确认媒体服务器能访问的 NAS 地址和解析端口。使用反代或端口映射时以实际解析入口为准。已配置专用解析入口时可以清空建议主机并明确勾选沿用当前地址。创建时先保存填写的全局地址，即使随后目录创建失败，地址也已生效。需要自动刷库时可勾选已有服务器，选择目标库。
3. **开始同步。** 保存后直接进入目录详情。默认执行[目录自检](features.md#输出目录自检)，若失败请先检查权限和挂载。点击「立即扫描整个目录」，或先选择子目录再点「扫描所选目录」。创建、选择和自检都不会提交扫描。打开入库请求查看已生成、跳过、冲突和失败计数，点「查看该目录的文件样本」核对结果。支持重试的请求可「按原目标重试」。

事件授权失效时，在「网盘账号 → 登录与事件凭证」中单独扫码更新事件授权。若首次联合授权未完成，可点「改为仅授权基础功能」重新扫码，稍后再开启事件同步。

已有同步目录时，首页直接展示入库概况、待处理事项、最近入库和近期运行。后续扫描可从「同步目录」发起。

### 按需接入媒体服务器

- **共享输出。** Emby 和 Jellyfin 可以只读挂载同一份输出，各自建库并设置用户权限。只读 STRM 时无需在 Vane 填写媒体服务器密钥，记得将两端取源地址加入白名单。网段和 NAT 出口会放行其后的其他设备，优先填写单个 IP。
- **自动刷库。** 在「连接管理 → 媒体服务器」分别添加实例，测试连接并读取库。在同步目录的「输出与绑定」选择目标库并保存。页面用服务器可见路径推荐目标，多个候选需手选。只生成 STRM 可跳过绑定。已有输出可点「刷新目标媒体库」并确认，或稍后处理。该操作通知整个目标库，不重扫网盘、不改写 STRM。Jellyfin 空库若未收录，请在服务器端手动扫描。新建同步目录默认开启[新片自动预热](features.md#媒体刷新与预热)。旧任务保留原设置，已有影片可在「MediaInfo 预热」点「补齐存量」。刷新受理、媒体收录、客户端试播需[分别确认](#首播记录)。两端路径一致可留空映射，挂载不同请按[挂载示例](deployment.md#接入已有-jellyfin)填写。
- **客户端直放。** 在已启用的媒体服务器详情中查看播放入口。地址按播放域名（未填时使用当前浏览器访问的主机）和监听端口推算。使用 HTTPS 反代或端口映射时，请在客户端填写实际对外地址。绑定后可点「检查播放连接」。手机和电视无需加入取源白名单。用获准用户播放、拖动并降低码率检查转码。
- **不同内容。** 需要不同过滤条件或附属文件时，在主任务添加[独立输出](features.md#受管文件与多目标输出)，分别自检后在主任务完整扫描。独立输出不继承媒体库绑定。

### 谁访问哪个地址

| 发起方 | 目标 | 默认单机示例 |
| --- | --- | --- |
| 管理员浏览器 | Vane 控制台 | `http://NAS_IP:10032` |
| 播放客户端 | Vane 播放入口 | `http://NAS_IP:10033` |
| Emby 或 Jellyfin | STRM 中的内部解析地址 | `http://NAS_IP:10032`（与管理端口复用；可选开启独立 `:20000`） |
| Vane | 媒体服务器原有上游 | 填该实例实际可达的地址和端口 |

在「系统设置 → NAS 地址」填写允许内部取源的媒体服务器直连地址。不要填手机或电视地址。多台服务器可共用内部地址，客户端按播放域名或端口选择实例。参见[播放与隔离](features.md#播放与隔离)。

## 日常操作

- **入库**　同步目录将一个网盘来源绑定到一个本地产物根。手动完整扫描只新增和更新。提交后从入库请求看排队与最终结果，从运行记录看本次执行和逐文件错误。后续变化由事件或[外部触发](#外部触发)通知。未开启事件时请手动同步。事件中断后按提示核对遗漏时段，增量只查近期变化，必要时指定目录或做全量同步。
- **手动批量整理**　进入「网盘管理」，打开下载目录，勾选文件和文件夹。点「新增策略」选择归档目标与命名模板，可在[附加策略](features.md#组合命名)里添加 LTX 或自定义标记，在「视频筛选」里设置杂项清理方式，保存后选择策略，必要时点「更改本次归档目标」。文件自动预览，文件夹点「加载所选文件夹预览」。核对去向并按需修正名称后，点「核对执行计划」。检查结果后勾选需要的项目并确认执行。命名修改只更新临时草稿，应用后需重新勾选。若选择「删除杂项」，请先点「查看杂项」核对清单。需要整理后入库时，请先确认目标已被同账号同步任务覆盖。见[网盘管理与手动策略](features.md#网盘管理与手动策略)。
- **复用整理策略**　在「整理归档」新增或编辑收件箱规则，选择同账号的策略，并单独选择来源和归档目标。多个收件箱可以共用一份策略。修改共享处理规则后，检查受影响的收件箱并按需重新开启自动归档。
- **云下载与整理**　把链接下载到同账号收件箱。下载成功后在「整理归档」点「加载收件箱预览」，检查视频、字幕、目标文件夹及名称，再核对执行计划。需要实际移动前先核对[写入开关](deployment.md#可选的收件箱整理写入)。整理成功后单独看入库结果。
- **追踪影片**　从首页最近入库打开影片追踪，以网盘文件 ID 核对其他输出。逐项检查托管文件、刷新和目标库条目。标题相同不足以确认关联。证据缺失时在原媒体服务器核对文件路径和媒体源。
- **维护**　在系统设置中保存并测试[通知](features.md#通知)，升级前先[停服备份](deployment.md#停服备份)并演练恢复。

## 首播记录

在「播放与诊断 → 链路自检」选实际绑定的服务器，核对挂载、路径、Host 和解析入口。导出脱敏报告。记录候选镜像、媒体服务器和终端版本、用户权限、直放与降码率两个时间窗。勿附带凭据、完整直链或真实敏感路径。

| 要确认的结果 | 可复核的证据 |
| --- | --- |
| 入库成功 | 有效登记和本地文件，检查逐文件失败 |
| 刷新与收录 | 刷新已受理后，原绑定库中出现匹配路径和媒体源的条目 |
| 直放 | 客户端经播放入口收到 302，同 UA 跟随 CDN 返回 200/206，实际起播并能拖动 |
| 转码回源 | 降码率后客户端持续播放，原媒体服务器有相应转码记录。内部解析 302 也可能来自探测 |

## 按现象排查

| 现象 | 处理 |
| --- | --- |
| 页面打不开或无法登录 | 查 [PG 启动日志](deployment.md#数据库启动排查)、映射端口和同源配置。初始化后用密码，服务重启后重新登录 |
| 浏览正常但写入失败 | 在对应输出运行「目录自检」。创建失败先查卷是否只读、`PUID`/`PGID` 权限、空间和配额。创建成功但替换失败，检查挂载是否支持原子交换。还原或清理失败时先停写，核对残留，勿按临时前缀批量删除 |
| 下载没收到回执 | 刷新同账号任务列表，确认是否已受理，避免重复添加 |
| 移动或改名结果未知 | 打开[原执行核验](features.md#整理归档)，检查文件 ID、父目录和内容，暂停重发 |
| 整理完成但未入库 | 从原执行打开目标目录请求，处理阻断原因后只重试入库 |
| 有 STRM 却搜不到 | 检查媒体服务器内是否真能读到文件、库绑定及[刷新状态](features.md#媒体刷新与预热) |
| 302 后仍无法播放 | 核对客户端网络、CDN 访问、UA、编码和用户权限。若浏览器访问容器名，检查是否经正确播放入口 |
| 还原后后台暂停 | 按[恢复顺序](deployment.md#恢复顺序)处理阻断，重新核验并确认开放 |

### 日志与监控

「实时日志」按播放、预热、入库（含刷库）、网盘、系统分类。可搜索片名、中文动作或 `status=302`，勾选「仅异常」查看警告和错误。点击一行展开技术字段。默认合并 30 秒内同一托管文件、播放器类别、路由与处理结果等字段相同的成功访问，次数按请求统计，耗时取最近一次。取消「合并重复请求」可逐条核对。错误、带诊断追踪 ID 的请求和无法确定托管文件的请求逐条显示。

[云下载](features.md#云下载)的提交和完成记录在「网盘」分类，下载任务名称来自 115 任务列表，仅在本次运行期间可查。播放和入库片名从当前托管视频文件名读取，不是刮削标题。播放的文件匹配在后台进行，暂未匹配、多条记录、文件已清理或名称不宜展示时可能显示「未知影片」。预热确认表示服务器已返回完整的时长和音视频轨。302 仅表示已发出重定向。日志采集受进程日志级别影响，日常查看请保留 INFO。

本机服务和播放日志合计最多 2000 条、最长 7 天，先达到的限制生效。每分钟有变化时及正常退出时写入数据目录的 `vane-activity-v1.json`，异常退出可能丢失最近一分钟。文件只存经过筛选的事件和内部标识，不保存片名、完整路径、凭据、直链或详细诊断。存档不可用时降级到内存，不覆盖无法识别的文件。播放失败页使用同一批记录。

管理端 `GET /api/v1/logs` 支持原有 `kind=service|playback`、`level`、`node_id` 和 `before`，新增 `category=playback|prewarm|library|cloud|system`、`grouped=true`（接口默认逐条）。`q` 同时检索片名、摘要和技术字段。返回行增加 `category`、`summary`、`title` 和 `repeats`。每页默认 100，最多 200。`/metrics` 默认要求管理 Bearer。可按账号核对事件缺口 `vane_event_source_coverage_gap`，按任务核对积压 `vane_event_queue` 和预热状态 `vane_prewarm_state`。

#### 播放诊断与链路追踪

在「播放与诊断 → 播放监控」开启诊断，然后复现播放、退出、续播和拖动。默认关闭，开启后采集 15 分钟，本进程内存只保留最近完成的 200 条。到期停止采集，仍可查看或导出。手动停止会同时清空记录，请先导出需要的 JSON。重启进程或到期后重新开启也会清空。

- 采集期间，已有的 `vane_proxy::access` 访问日志通过 `trace_id` 对应诊断记录，清空诊断不删除原有访问日志。展开请求可以查看追踪 ID、播放器类别、Range、Content-Range、HTTP 状态、处理决策和各阶段距请求开始的耗时。耗时截至收到响应头，不含后续流传输。302 后播放器对 CDN 的请求、解码与实际播放位置不经过 Vane。
- 排查续播时，优先按同一播放会话筛选，再按条目对照前一次的进度或停止上报与本次起点。查询参数和小型 JSON 中的时间以 ticks 字符串导出，界面显示整秒。开始、进度和停止上报仅在声明长度且不超过 16 KiB 时解析请求体。缺失字段不代表位置为零。
- 排查回源 500 时，按同一片源核对相近时间的内部解析、来源校验和取链结果，再结合媒体服务器日志判断。会话、条目和片源标记仅在本轮有效。相同片源可能同时有多次播放，不能仅凭标记认定请求因果关系。
- 记录使用固定分类和匿名标记，不保存完整 URL、原始 UA、播放键、认证头和请求体。导出仅包含当前筛选结果，含时间、进度和 Vane 服务器 ID，分享前请核对。

管理接口 `GET /api/v1/playback-diagnostics` 返回剩余秒数、容量和按完成顺序倒排的记录。`PUT` 同一路径提交 `{"enabled":true}` 开启，采集中重复开启不会清空或延长。`{"enabled":false}` 停止并清空。浏览器写操作沿用管理会话的 CSRF 校验。

## 外部触发

管理员可在控制台「同步目录 → 规则与设置」或「系统设置 → 运维工具 → 定点入库联调」直接签发与吊销任务专用 Webhook 凭据（也支持调用 `POST /api/v1/sync-tasks/{task_id}/webhook-clients`），将一次性返回的 token 保存到接入方受保护的配置。每个凭据只允许该任务的子目录，同任务的不同凭据也不能查询或取消彼此的请求。管理 Token、浏览器 Cookie 和旧 `VANE_WEBHOOK_SECRET` 均不能代替该凭据。

管理员可用同一路径 GET 查询凭据，用 `DELETE /api/v1/webhook-clients/{id}` 撤销。接入方用 `POST /api/v1/library/requests/{request_id}/cancel` 取消本凭据提交的请求。

上游支持自定义 HTTP 时，按以下格式提交。

```text
Method: POST
URL: http://<VANE_ADMIN_HOST>:10032/api/v1/library/requests
Authorization: Bearer <任务专用调用凭据>
Idempotency-Key: <完成事件的稳定唯一键>
Content-Type: application/json
```

请求体填写网盘目标目录。

```json
{"path":"Shows/Series/Season 1"}
```

任务由凭据确定，body 不接受 `task_id` 或 `force`。path 可以是任务根内的相对子目录，或位于该任务根内的网盘绝对子目录，拒绝任务根、空路径、点段、反斜杠和越界路径。停用任务不能受理新 Webhook，请先由管理员启用任务。需要根扫描或一次强制运行时，使用独立的[管理 CLI](#管理-cli)和[管理脚本](../deploy/admin_request.py)。

MoviePilot 在整理完成后填写归档目录，转存机器人在确认转存完成后填写保存目录，等待网盘索引可见后再发送。若只给文件路径，可用脚本的 `--parent-of-file` 取父目录。只有 file_id 而没有目录输出的上游继续使用事件发现，不能把文件 ID 当成路径。

202 表示请求已持久保存，保存 `request_id` 后查询 `GET /api/v1/library/requests/{request_id}`，预分配的 run_id 尚不保证运行行存在。回执丢失、网络异常或重试时必须用原凭据、原键和原路径，相同键返回原身份及原结果，不重新定位替代目录。同键不同路径返回 409。不同完成事件使用不同键，不能每次重试生成随机键，也不能永久使用一个固定键代表多个事件。幂等键为 1–128 字节可见 ASCII。

若上游不能提供可复用的事件身份或自定义幂等请求头（如 MoviePilot 自定义 Webhook、下载器回调等），可直接使用同一任务专用凭据调用**生态兼容入口** `POST /api/v1/library/webhook`（请求体上限 256 KiB）：自动忽略额外 JSON 字段、支持 `path`/`dir`/`file_path` 以及 MoviePilot `data.transferinfo.target_diritem.path` / `data.transferinfo.target_item.path` 等常见路径字段（支持 `parent_of_file: true`）。未传 `Idempotency-Key` 时，载荷中的具体文件路径会纳入 5 分钟去重键以避免同季连发剧集被吞掉；同目录仍有尚未开始观察的排队请求时直接复用合并，前序请求已进入观察或已结算时自动创建新请求。所有任务隔离、目录边界、停用拒绝与限流约束与严格接口一致。更换为另一个凭据会改变幂等和结果归属，旧凭据撤销后由管理员查询或取消遗留请求，不自动把旧请求转给新凭据。

[deploy/trigger_path.py](../deploy/trigger_path.py) 使用 Python 3，不依赖额外包。`VANE_TRIGGER_URL` 是服务的 origin，默认 `http://127.0.0.1:10032`，不接受用户信息、路径前缀、query 或 fragment。任务专用 token 通过 `VANE_LIBRARY_TOKEN` 进程环境提供，不放入命令行、仓库或输出。脚本不读取旧共享密钥，不自动重试。

```sh
export VANE_TRIGGER_URL=http://127.0.0.1:10032
# VANE_LIBRARY_TOKEN is supplied by the protected automation environment.
# Save the event key before calling the script; reuse it after any lost receipt.
python3 deploy/trigger_path.py submit --path 'Shows/Series/Season 1' --idempotency-key 'upstream-event-123'
python3 deploy/trigger_path.py submit --path '/Media/Shows/Series/Episode.mkv' --parent-of-file --idempotency-key 'upstream-event-124'
python3 deploy/trigger_path.py show '<REQUEST_UUID>'
python3 deploy/trigger_path.py wait '<REQUEST_UUID>' --wait-secs 300 --poll-secs 2
python3 deploy/trigger_path.py cancel '<REQUEST_UUID>'
python3 deploy/trigger_path.py wait '<REQUEST_UUID>'
```

脚本的 `submit/show/cancel` 成功返回 0，输出固定的 request_id、run_id、task_id、state、issue 和 cancel_requested。未知字段和远端错误体不输出，响应最多 64 KiB，禁止重定向，并检查查询身份及等待中的任务归属。提交不自动等待，取消成功只表示持久记录取消，仍须等待最终结算。

401 表示凭据不可用，404 表示该凭据不能访问目标请求，409 表示同键冲突或当前绑定不允许受理，429 表示入口/请求容量限制。解决原因后用原键重试原事件，明确新工作才用新键。忙碌或冷却发生在已受理工作执行时，保留请求等待，不要求反复重新提交。

## 管理 CLI

`vane admin` 连接 all/core，使用 `VANE_ADMIN_TOKEN` 鉴权（固定令牌模式填写环境变量中的管理令牌；NAS 密码模式可在「系统设置 → 安全与密码」签发具有「管理 CLI」权限的分域 API 密钥作为 `VANE_ADMIN_TOKEN`，不能直接用临时密码或管理密码调用 CLI）。令牌由保护环境提供，不要写进命令行。

地址优先级为 `--url` > `VANE_ADMIN_URL` > `http://127.0.0.1:10032/`。`--url` 和 `--timeout-secs` 放在命令之前，HTTP(S) 地址可带反代基础路径，例如 `https://nas.example.com/vane/`，API 会请求该路径下的 `api/v1/...`。地址不接受用户名、密码、查询串或片段。

```bash
docker compose exec -T vane vane admin overview
docker compose exec -T vane vane admin tasks list
docker compose exec -T vane vane admin playback-stats
```

每次 HTTP 请求默认总超时 15 秒，`--timeout-secs` 可设 1–120，连接超时最多 3 秒。响应正文最多 8 MiB，JSON 超限或无法解析均失败。禁止跟随重定向，写请求不自动重试，网络失败、响应读取失败或超时后，服务端可能已受理写入。手动扫描应保存 request_id 后查询请求，回执丢失则使用原幂等键和原选项重新提交，其他写操作先查询对应资源状态。

| 命令 | 现有 API / 行为 |
| --- | --- |
| `overview` / `playback-stats` | 查询总览、进程生命周期播放统计 |
| `recovery status` / `recovery pause` / `recovery resume` / `recovery admit` | 查询暂停状态与模式 / 在线暂停后台调度 / 日常继续后台调度（不改动目录身份与核验状态，无法绕过 `recovery` 保护）/ 备份恢复确认（核对挂载、重绑目录身份并清空旧恢复状态，成功返回 HTTP 204） |
| `accounts list` / `accounts show UUID` | 查询账号及配额、事件摘要，输出不含网盘凭据 |
| `servers list` / `servers show UUID` | 查询媒体实例与路由配置，输出不含 API Key |
| `tasks list` / `tasks show UUID` | 查询任务、同步策略和运行摘要 |
| `tasks enable UUID` / `tasks disable UUID` | PATCH 任务 enabled，不取消当前运行 |
| `tasks run UUID --mode INCREMENTAL [--idempotency-key KEY]` | 持久受理手动增量请求，不能传目录，不接管其他暂停运行 |
| `tasks run UUID --mode FULL --directory DIR [--idempotency-key KEY]` | 持久受理手动扫描，`/` 明确选择任务根，响应包含 request_id |
| `requests list --task UUID [--after UUID]` | 最新在前，每页至多 100 条，原样输出 items、next_cursor，不自动抓取全部历史 |
| `requests show UUID --task UUID` | 输出 `{request,run,observation}`，尚未分配运行时 run 为 null |
| `requests retry UUID --task UUID --idempotency-key KEY` | 对已失败或取消并结算的原请求创建新键重试，固定原目标及选项，同键重放不创建第二条工作 |
| `requests cancel UUID --task UUID` | 持久记录取消，输出请求视图，202 不表示取消已完成，终态保持原结果 |
| `requests wait UUID --task UUID [--poll-secs N] [--wait-secs N]` | 等待请求结果，默认每 2 秒查询，最多 300 秒，待复核立即退出 |
| `runs list [--task UUID] [--status STATUS] [--mode MODE] [--before UUID] [--limit N]` | 原有稳定游标分页，默认 20 条、1–200，不会自动抓取所有历史 |
| `runs show UUID` / `runs cancel UUID` | 查询详情 / 按运行 ID 请求安全停止，取消受理不代表已结束 |
| `runs wait UUID [--poll-secs N] [--wait-secs N]` | 轮询指定运行至终态，默认每 2 秒查询、最多等待 300 秒 |
| `prewarm show TASK_UUID` / `prewarm run TASK_UUID` | 查询预热 / 按已保存策略入队一次，仍遵守 P2 让步、间隔与 NFO Saver 边界 |

使用 `vane admin tasks delete <UUID> --confirm` 永久删除任务，保留磁盘和网盘文件。只想暂停时使用 disable。手动扫描必须显式选模式。FULL 用 `/` 选根或填相对目录，INCREMENTAL 不带目录。停用任务可用 `--force` 单次运行。重试提交须沿用任务、模式、目录、force 和原幂等键，省略键会创建新工作。请求尚未分配运行时 `run=null`，用 `requests wait` 跟踪到结算。取消不撤销已发生的写入。

CLI 等待轮询 1–60 秒，总期限 1–86400 秒。下表的请求等待状态也适用于 `trigger_path.py wait`。超时不取消服务端任务。

| 退出码 | 含义 |
| --- | --- |
| 0 | 普通 HTTP 操作成功，`requests wait` 观察到 succeeded，`runs wait` 观察到 COMPLETED |
| 1 | 配置/HTTP/响应错误，`runs wait` 超时或进入非 COMPLETED 终态 |
| 2 | 参数错误，未发送请求 |
| 3 | `requests wait` 观察到 failed |
| 4 | `requests wait` 观察到 cancelled |
| 5 | `requests wait` 观察到 needs_review，需人工核对，不自动重试 |
| 6 | `requests wait` 的客户端等待期限到达，请求继续保留在服务端 |
