# Vane 管理员手册

第一次使用时，先选一部能在网盘中访问的影片，走完入库和播放流程。已有网盘文件可以直接扫描。云下载、整理归档和 AI 命名均可跳过。115 自动清理尚未开放。

[安装](deployment.md) · [排查](#按现象排查) · [外部触发](#外部触发) · [管理 CLI](#管理-cli)

## 从空项目到第一部影片

1. **安装并登录。** 按[安装指南](deployment.md#单文件-compose)选择独立数据库或已有 PostgreSQL 的专用空库。服务健康后完成首次设密。重新登录使用管理密码，保留项目卷和主密钥。
2. **确认 NAS 地址。** 在「系统设置 → NAS 地址」保存媒体服务器能访问的地址。先核对下表的访问方向，尤其是修改过端口映射的部署。
3. **连接网盘。** 在「连接管理 → 驱动配置」保存已获批的 115 App ID，进入「网盘账号」扫码。能浏览目标网盘目录后再继续。
4. **挂载并连接媒体服务器。** 让媒体服务器只读挂载输出目录，在 Emby 或 Jellyfin 中把对应目录加入媒体库。在 Vane 添加该实例，测试连接并读取媒体库。按[挂载示例](deployment.md#接入已有-jellyfin)核对路径映射和内部解析来源。
5. **创建同步目录。** 选定网盘来源和本地输出，在「输出与绑定」对主输出和每个独立输出分别点击「目录自检」，再保存服务器绑定。[目录自检](features.md#输出目录自检)无需媒体服务器或已入库样本。换盘或修改挂载后重新检查。
6. **扫描一个小目录。** 显式提交扫描，打开入库请求，等运行结束。在托管文件中检查生成的 STRM，再去目标媒体库确认影片已出现。多输出环境按[每个输出](features.md#受管文件与多目标输出)分别检查。
7. **试播。** 用有权限的媒体用户登录播放入口，播放同一影片并拖动进度。再降低码率，确认媒体服务器显示转码且客户端持续播放。保留[首播记录](#首播记录)。

### 谁访问哪个地址

| 发起方 | 目标 | 默认单机示例 |
| --- | --- | --- |
| 管理员浏览器 | Vane 控制台 | `http://NAS_IP:19799` |
| 播放客户端 | Vane 播放入口 | `http://NAS_IP:19797` |
| Emby 或 Jellyfin | STRM 中的内部解析地址 | `http://NAS_IP:19798` |
| Vane | 媒体服务器原有上游 | 填该实例实际可达的地址和端口 |

只向可信来源开放管理和内部解析端口。多实例分别核对 Host、来源范围、授权目录和[代理节点授权](features.md#播放与隔离)。一个实例播放成功不能证明其他实例的隔离有效。

## 日常操作

- **入库**　同步目录将一个网盘来源绑定到一个本地产物根。手动完整扫描只新增和更新。提交后从入库请求看排队与最终结果，从运行记录看本次执行和逐文件错误。定时增量和[外部触发](#外部触发)适合后续更新。
- **云下载与整理**　把链接下载到同账号收件箱。下载成功后在「整理归档」预演，检查视频、字幕、目标文件夹及名称。需要实际移动前先核对[写入开关](deployment.md#可选的收件箱整理写入)。整理成功后单独看入库结果。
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
| 浏览正常但写入失败 | 在对应输出运行「目录自检」。创建失败先查卷是否只读、UID 10001 权限、空间和配额。创建成功但替换失败，检查挂载是否支持原子交换。还原或清理失败时先停写，核对残留，勿按临时前缀批量删除 |
| 下载没收到回执 | 刷新同账号任务列表，确认是否已受理，避免重复添加 |
| 移动或改名结果未知 | 打开[原执行核验](features.md#整理归档)，检查文件 ID、父目录和内容，暂停重发 |
| 整理完成但未入库 | 从原执行打开目标目录请求，处理阻断原因后只重试入库 |
| 有 STRM 却搜不到 | 检查媒体服务器内是否真能读到文件、库绑定及[刷新状态](features.md#媒体刷新与预热) |
| 302 后仍无法播放 | 核对客户端网络、CDN 访问、UA、编码和用户权限。若浏览器访问容器名，检查是否经正确播放入口 |
| 还原后后台暂停 | 按[恢复顺序](deployment.md#恢复顺序)处理阻断，重新核验并确认开放 |

### 日志与监控

管理端 `GET /api/v1/logs` 可按 `kind=service` 或 `kind=playback`、最低级别和节点筛选。每页默认 100，最多 200，使用 `before` 翻页。日志仅保留近期内存记录。`/metrics` 默认要求管理 Bearer。可按账号核对事件缺口 `vane_event_source_coverage_gap`，按任务核对积压 `vane_event_queue` 和预热状态 `vane_prewarm_state`。

## 外部触发

管理员通过 `POST /api/v1/sync-tasks/{task_id}/webhook-clients` 为一个同步任务签发调用凭据，将一次性返回的 token 保存到接入方受保护的配置。每个凭据只允许该任务的子目录，同任务的不同凭据也不能查询或取消彼此的请求。管理 Token、浏览器 Cookie 和旧 `VANE_WEBHOOK_SECRET` 均不能代替该凭据。

管理员可用同一路径 GET 查询凭据，用 `DELETE /api/v1/webhook-clients/{id}` 撤销。接入方用 `POST /api/v1/library/requests/{request_id}/cancel` 取消本凭据提交的请求。

上游支持自定义 HTTP 时，按以下格式提交。

```text
Method: POST
URL: http://<VANE_ADMIN_HOST>:19799/api/v1/library/requests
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

若上游不能提供可复用的事件身份或自定义幂等请求头，先在接入脚本中持久保存键，再提交，不得通过旧接口回退。更换为另一个凭据会改变幂等和结果归属，旧凭据撤销后由管理员查询或取消遗留请求，不自动把旧请求转给新凭据。

[deploy/trigger_path.py](../deploy/trigger_path.py) 使用 Python 3，不依赖额外包。`VANE_TRIGGER_URL` 是服务的 origin，默认 `http://127.0.0.1:19799`，不接受用户信息、路径前缀、query 或 fragment。任务专用 token 通过 `VANE_LIBRARY_TOKEN` 进程环境提供，不放入命令行、仓库或输出。脚本不读取旧共享密钥，不自动重试。

```sh
export VANE_TRIGGER_URL=http://127.0.0.1:19799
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

`vane admin` 连接 all/core，适用于配有固定管理令牌的部署。NAS 密码模式的内部令牌由进程随机生成，不能用管理密码或初始化码调用 CLI。固定令牌由保护环境提供 `VANE_ADMIN_TOKEN`，不要写进命令行。

地址优先级为 `--url` > `VANE_ADMIN_URL` > `http://127.0.0.1:19799/`。`--url` 和 `--timeout-secs` 放在命令之前，HTTP(S) 地址可带反代基础路径，例如 `https://nas.example.com/vane/`，API 会请求该路径下的 `api/v1/...`。地址不接受用户名、密码、查询串或片段。

```bash
docker compose exec -T vane vane admin overview
docker compose exec -T vane vane admin tasks list
docker compose exec -T vane vane admin playback-stats
```

每次 HTTP 请求默认总超时 15 秒，`--timeout-secs` 可设 1–120，连接超时最多 3 秒。响应正文最多 8 MiB，JSON 超限或无法解析均失败。禁止跟随重定向，写请求不自动重试，网络失败、响应读取失败或超时后，服务端可能已受理写入。手动扫描应保存 request_id 后查询请求，回执丢失则使用原幂等键和原选项重新提交，其他写操作先查询对应资源状态。

| 命令 | 现有 API / 行为 |
| --- | --- |
| `overview` / `nodes` / `playback-stats` | 查询总览、活跃代理节点、进程生命周期播放统计 |
| `recovery status` / `recovery review` | 查询保护状态 / 核验整体恢复绑定和阻断项，核验建议 `--timeout-secs 120` |
| `recovery admit EPOCH_UUID EVIDENCE_HASH` | 显式接受整体核验并开放后台写入，服务端重新核验与原子保存审计，成功 HTTP 204 输出 JSON `null` 并退出 0 |
| `recovery files list [--task UUID] [--after UUID]` | 查询 WRITING/MOVING 意向，沿用受管文件稳定分页，不读取文件内容 |
| `recovery files review FILE_UUID` | 按文件 ID 只读核验原路径与待移动目标，返回代次、证据摘要和允许动作 |
| `recovery files dispose FILE_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 明确处置当前核验，ACTION 为 `retain_source`、`retain_target` 或 `abandon_intent`，只改登记并保留文件 |
| `recovery credentials list` | 返回当前 held 代次、pending 账号及活动/准备/历史完成回执的平铺列表，列表不授予处置或开放资格 |
| `recovery credentials review ACCOUNT_UUID` | 按账号 ID 核验当前同身份授权证明、持久新凭据及加密日志，返回证据摘要，不重放或删除日志，建议 `--timeout-secs 120` |
| `recovery credentials prepare ACCOUNT_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 显式登记归档准备，ACTION 固定为 `supersede_by_reauthorization` |
| `recovery credentials copy-review ACCOUNT_UUID` | 重新核验未完成准备的来源与全部尝试，返回本次允许的 `copy` 或 `complete` 阶段 |
| `recovery credentials copy ACCOUNT_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 明确登记新尝试后创建整套 EXCL 副本，所有原件及旧尝试保留 |
| `recovery credentials complete ACCOUNT_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 核验整套完整副本、fsync 并保存完成回执，比较结算对应旧 pending |
| `recovery credentials settlement-review ACCOUNT_UUID PREPARATION_UUID` | 使用当前代次与同身份授权独立核验历史完成回执和保留布局 |
| `recovery credentials settle ACCOUNT_UUID PREPARATION_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 明确接续终态结算，返回原完成回执，不重放复制 |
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

手动扫描必须显式选模式。FULL 用 `/` 选根或填相对目录，INCREMENTAL 不带目录。停用任务可用 `--force` 单次运行，退役任务不能强制执行。重试提交须沿用任务、模式、目录、force 和原幂等键，省略键会创建新工作。请求尚未分配运行时 `run=null`，用 `requests wait` 跟踪到结算。取消不撤销已发生的写入。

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
