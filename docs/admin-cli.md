# NAS 管理 CLI

更新日期：2026-12-11。手动触发使用持久请求；已补齐稳定幂等键和请求查询、等待、取消，恢复开放的 HTTP 204 回执按下述契约处理，验证进度见[项目状态](status.md)。

`vane admin` 使用现有 all/core 的 Admin REST API，适合 NAS 定时任务和 SSH 运维。客户端只读取管理地址和 Admin Token，不启动监听器、不连接数据库、不读取主密钥或服务端 TOML，也不需要 115 App ID。源码构建或容器镜像须包含本批改动；完整命令帮助为 `vane admin help`。

## 连接与鉴权

地址优先级为 `--url` > `VANE_ADMIN_URL` > `http://127.0.0.1:19799/`。`--url` 和 `--timeout-secs` 放在命令之前；HTTP(S) 地址可带反代基础路径，例如 `https://nas.example.com/vane/`，API 会请求该路径下的 `api/v1/...`。地址不接受用户名、密码、查询串或片段。

令牌只从 `VANE_ADMIN_TOKEN` 环境变量读取，须为非空、无空白的可打印 ASCII；没有令牌命令行参数。直接运行时由进程环境或密钥管理器提供，不把密钥写入命令历史。容器内执行可沿用服务已有环境：

```bash
docker compose exec -T vane vane admin overview
docker compose exec -T vane vane admin tasks list
docker compose exec -T vane vane admin playback-stats
```

这些命令面向 all/core 的管理端口；独立 proxy 的运维端口没有管理 API。若部署改了 Admin 端口，显式传 `--url` 或为客户端设置 `VANE_ADMIN_URL`；该变量不改变服务端监听地址。

每次 HTTP 请求默认总超时 15 秒，`--timeout-secs` 可设 1–120，连接超时最多 3 秒。响应正文最多 8 MiB，JSON 超限或无法解析均失败。禁止跟随重定向，写请求不自动重试；网络失败、响应读取失败或超时后，服务端可能已受理写入。手动扫描应保存 request_id 后查询请求，回执丢失则使用原幂等键和原选项重新提交；其他写操作先查询对应资源状态。

## 命令与输出

| 命令 | 现有 API / 行为 |
| --- | --- |
| `overview` / `nodes` / `playback-stats` | 查询总览、活跃代理节点、进程生命周期播放统计 |
| `recovery status` / `recovery review` | 查询保护状态 / 核验整体恢复绑定和阻断项；核验建议 `--timeout-secs 120` |
| `recovery admit EPOCH_UUID EVIDENCE_HASH` | 显式接受整体核验并开放后台写入；服务端重新核验与原子保存审计，成功 HTTP 204 输出 JSON `null` 并退出 0 |
| `recovery files list [--task UUID] [--after UUID]` | 查询 WRITING/MOVING 意向，沿用受管文件稳定分页；不读取文件内容 |
| `recovery files review FILE_UUID` | 按文件 ID 只读核验原路径与待移动目标，返回代次、证据摘要和允许动作 |
| `recovery files dispose FILE_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 明确处置当前核验，ACTION 为 `retain_source`、`retain_target` 或 `abandon_intent`；只改登记并保留文件 |
| `recovery credentials list` | 返回当前 held 代次、pending 账号及活动/准备/历史完成回执的平铺列表；列表不授予处置或开放资格 |
| `recovery credentials review ACCOUNT_UUID` | 按账号 ID 核验当前同身份授权证明、持久新凭据及加密日志，返回证据摘要；不重放或删除日志，建议 `--timeout-secs 120` |
| `recovery credentials prepare ACCOUNT_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 显式登记归档准备；ACTION 固定为 `supersede_by_reauthorization` |
| `recovery credentials copy-review ACCOUNT_UUID` | 重新核验未完成准备的来源与全部尝试，返回本次允许的 `copy` 或 `complete` 阶段 |
| `recovery credentials copy ACCOUNT_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 明确登记新尝试后创建整套 EXCL 副本；所有原件及旧尝试保留 |
| `recovery credentials complete ACCOUNT_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 核验整套完整副本、fsync 并保存完成回执，比较结算对应旧 pending |
| `recovery credentials settlement-review ACCOUNT_UUID PREPARATION_UUID` | 使用当前代次与同身份授权独立核验历史完成回执和保留布局 |
| `recovery credentials settle ACCOUNT_UUID PREPARATION_UUID EPOCH_UUID EVIDENCE_HASH ACTION` | 明确接续终态结算，返回原完成回执，不重放复制 |
| `accounts list` / `accounts show UUID` | 查询账号及配额、事件摘要，输出不含网盘凭据 |
| `servers list` / `servers show UUID` | 查询媒体实例与路由配置，输出不含 API Key |
| `tasks list` / `tasks show UUID` | 查询任务、同步策略和运行摘要 |
| `tasks enable UUID` / `tasks disable UUID` | PATCH 任务 enabled；不取消当前运行 |
| `tasks run UUID --mode INCREMENTAL [--idempotency-key KEY]` | 持久受理手动增量请求；不能传目录，不接管其他暂停运行 |
| `tasks run UUID --mode FULL --directory DIR [--idempotency-key KEY]` | 持久受理手动扫描；`/` 明确选择任务根，响应包含 request_id |
| `requests list --task UUID [--after UUID]` | 最新在前，每页至多 100 条；原样输出 items、next_cursor，不自动抓取全部历史 |
| `requests show UUID --task UUID` | 输出 `{request,run,observation}`；尚未分配运行时 run 为 null |
| `requests retry UUID --task UUID --idempotency-key KEY` | 对已失败或取消并结算的原请求创建新键重试，固定原目标及选项；同键重放不创建第二条工作 |
| `requests cancel UUID --task UUID` | 持久记录取消，输出请求视图；202 不表示取消已完成，终态保持原结果 |
| `requests wait UUID --task UUID [--poll-secs N] [--wait-secs N]` | 等待请求结果；默认每 2 秒查询，最多 300 秒；待复核立即退出 |
| `runs list [--task UUID] [--status STATUS] [--mode MODE] [--before UUID] [--limit N]` | 原有稳定游标分页，默认 20 条、1–200；不会自动抓取所有历史 |
| `runs show UUID` / `runs cancel UUID` | 查询详情 / 按运行 ID 请求安全停止；取消受理不代表已结束 |
| `runs wait UUID [--poll-secs N] [--wait-secs N]` | 轮询指定运行至终态；默认每 2 秒查询、最多等待 300 秒 |
| `prewarm show TASK_UUID` / `prewarm run TASK_UUID` | 查询预热 / 按已保存策略入队一次；仍遵守 P2 让步、间隔与 NFO Saver 边界 |

触发同步必须显式给 `--mode`，只能为 `FULL` 或 `INCREMENTAL`。目录不允许空、绝对路径（除 `/`）、`.`、`..`、空段、末尾 `/`、反斜杠或控制字符。停用任务显式加 `--force` 可运行一次，不改变任务开关；R3 [退役任务](resource-lifecycle.md)永久拒绝运行，`--force` 不得绕过。[持久手动请求](library-requests.md#管理手动扫描r4-首批)忙时排队，不接管其他暂停运行；只做新增、更新与安全物化。

`--idempotency-key` 接受 1–128 字节可见 ASCII，并原样作为 JSON 的 `idempotency_key` 发送。脚本应在提交前保存一个不含凭据的操作键；回执丢失、网络错误或超时后，以同任务、同键、同模式/目录/force 再次提交，取得原 request_id 和结果。相同键改变选项返回 409（idempotency_conflict），需要另一次工作时显式换新键。省略键仍由服务端为每次调用生成新键，适用于一次性提交，不能安全地盲目重试。CLI 不自动重试写入或保存密钥。

请求命令必须给 `--task`；列表可将上页的非空 `next_cursor` 作为下一页 `--after`。分页始终最新在前；列表包含该任务的各来源请求，不只包含手动来源。等待时核对任务、请求及已分配运行身份；状态取请求的 `state`，不会把 run=null 当作 404，也不会因运行已 COMPLETED 而抢先把未结算请求当作成功。

运行筛选的 STATUS/MODE 使用领域规范值，如 `RUNNING`、`PAUSED_COOLDOWN`、`COMPLETED`、`ABORTED_ERROR`、`DELETE_FROZEN`、`CANCELLED` 及 `FULL`、`INCREMENTAL`、`PATH_TRIGGER`、`EVENT`、`FILE_REPAIR`。重复参数、未知参数、非法 UUID 或越界数字直接拒绝。

本地意向处置先取消该任务的旧运行和非终态入库请求，按 [恢复契约](recovery-admission.md#未决本地意向的逐条核验与处置)选择本次允许的动作。客户端不自动选择动作或重试；回执丢失时使用原代次、摘要和动作查询已保存处置，服务端仍复核当前绑定与文件。处置成功后重新执行整体 review/admit；凭据 pending 等其他阻断项继续保护。

凭据各写入阶段必须显式给固定 ACTION，命令据此发送 `acknowledge_current_state=true`；账号、准备和代次均须为非 nil UUID。每个阶段重新核验后使用该阶段摘要，不复用准备核验作为复制/完成确认；建议单次请求超时 120 秒。超时或回执丢失不自动重试，先 `credentials list` 查看持久阶段，未完成准备用 `copy-review` 接续，已完成回执用 `settlement-review`/`settle` 接续。新的授权、恢复代次或文件对象身份变化必须重新核验。处置不接受文件路径、归档名字或凭据，完成后仍须整体 review/admit；精确资格见[管理处置契约](credential-journal-disposition.md#管理处置入口)。

正常请求在 stdout 输出一个紧凑 JSON 值，可交给 `jq`，保留 API 的字符串 ID 和大整数计数。客户端另对凭据字段及响应中回显的 Admin Token 脱敏。stderr 只输出固定错误、HTTP 状态及已知错误码，不打印远端错误消息、响应原文、请求地址或 Location。

| 退出码 | 含义 |
| --- | --- |
| 0 | 普通 HTTP 操作成功；`requests wait` 观察到 succeeded；`runs wait` 观察到 COMPLETED |
| 1 | 配置/HTTP/响应错误；旧 `runs wait` 超时或进入非 COMPLETED 终态 |
| 2 | 参数错误，未发送请求 |
| 3 | `requests wait` 观察到 failed |
| 4 | `requests wait` 观察到 cancelled |
| 5 | `requests wait` 观察到 needs_review，需人工核对，不自动重试 |
| 6 | `requests wait` 的客户端等待期限到达；请求继续保留在服务端 |

HTTP 202 仅表示已受理，运行可能尚未分配。保存 request_id，使用 `requests wait` 跟踪 waiting、running 直至请求成功、失败、取消或待复核。业务结果输出完整详情 JSON；等待期限到达时输出最后一份详情（若无快照则 stdout 为空），stderr 给固定提示并以 6 退出。`cancel_requested=true` 仍不代表 cancelled；等待继续以 state 为准。取消不回滚已有副作用，也不释放未决整理的持久占用。

两类等待的轮询间隔均为 1–60 秒，期限为 1–86400 秒，期限覆盖睡眠和在途 HTTP 请求。HTTP/协议错误立即以 1 退出、stdout 为空，不自动重试；单次 HTTP 超时也属于 1，`requests wait` 只有总体等待期限耗尽才返回 6。未知请求状态或身份错配按协议错误处理。CLI 超时或退出不会取消服务端请求/运行；可用原 request_id 再次等待，或显式 cancel 后继续等待取消结算。

`runs show/wait` 保留既有语义，只适用于已经存在的运行，预分配 ID 尚无记录时仍会返回 404。`runs wait` 等待 RUNNING、PAUSED_COOLDOWN，COMPLETED 退出 0，其他终态/期限到达退出 1，超时输出最后一份运行快照；不会主动恢复旧暂停 FULL。COMPLETED 仅表示运行结束，仍需查看逐文件结果；持久请求的最终结果应使用 `requests wait`。

`recovery admit` 的空响应只在服务端返回约定的 HTTP 204 时视为成功，输出 `null` 不合成核验状态；可再用 `recovery status` 查询。其他命令仍要求 JSON，HTTP 200 空正文、意外的 HTTP 204 和 HTTP 错误继续以 1 退出；不会重试写入。

## NAS 脚本示例

以下脚本使用容器已有 Admin Token，显式选择一个任务；`TASK_ID` 替换为任务列表中的 UUID。需要宿主安装 `jq`。`OPERATION_KEY` 由调度器的本次触发身份或事先保存的操作记录提供；同一操作重跑脚本必须复用它，新操作显式换新键。不要在每次重试时重新生成时间戳或 UUID。

```bash
#!/bin/sh
set -eu
TASK_ID=019ea40d-5810-7000-8000-000000000001
OPERATION_KEY=${1:?pass the saved operation key}
accepted=$(docker compose exec -T vane vane admin tasks run "$TASK_ID" \
  --mode INCREMENTAL --idempotency-key "$OPERATION_KEY")
request_id=$(printf '%s\n' "$accepted" | jq -er '.request_id')
docker compose exec -T vane vane admin requests wait "$request_id" \
  --task "$TASK_ID" --wait-secs 300
```

也可直接使用仓库中的 [admin_request.py](../deploy/admin_request.py)，宿主只需 Python 3 和 Docker Compose，无需 jq。在 Compose 项目目录执行，脚本不读取或保存 Token，只调用容器 CLI；接收成功后输出等待结果，退出码沿用上述契约：

```bash
python3 /path/to/vane/deploy/admin_request.py --task "$TASK_ID" \
  --mode INCREMENTAL --idempotency-key "$OPERATION_KEY" --wait-secs 300
```

两种脚本均不自动重试或取消。提交失败后用原键和原选项重跑；等待超时可用保存的 request_id 再等，或原键重跑脚本取得同一请求。failed、cancelled、needs_review 原键重放仍返回原结果；核对原因后确实需要新工作才换新键。该操作键只用于手动请求，不替代[增量 cron](library-requests.md#增量-cron-持久受理r4-第三批)自动生成的持久触发身份。

手动扫描子目录和排队预热：

```bash
docker compose exec -T vane vane admin tasks run "$TASK_ID" --mode FULL \
  --directory '电视剧/新剧' --idempotency-key "$OPERATION_KEY"
docker compose exec -T vane vane admin prewarm run "$TASK_ID"
```

查询、翻页与显式取消：

```bash
docker compose exec -T vane vane admin requests list --task "$TASK_ID"
docker compose exec -T vane vane admin requests list --task "$TASK_ID" --after "$NEXT_CURSOR"
docker compose exec -T vane vane admin requests show "$REQUEST_ID" --task "$TASK_ID"
docker compose exec -T vane vane admin requests cancel "$REQUEST_ID" --task "$TASK_ID"
docker compose exec -T vane vane admin requests wait "$REQUEST_ID" --task "$TASK_ID"
```

新入库自动定向预热仍使用[任务自动预热开关](operations-p1.md#新入库自动预热)，一次手动预热执行已保存的扫描策略。上游目录回调继续使用[独立 Webhook 密钥和发送模板](ecosystem-triggers.md)。账号扫码、修改完整配置、删除审批与文件修复仍由管理台或对应 REST API 完成。

## 验证边界

离线 HTTP Mock 和真实 CLI 子进程覆盖命令映射、扫描范围、Unicode 目录、鉴权、反代路径、大整数字符串、脱敏、拒绝重定向、请求/等待超时、暂停后完成及各终态退出码。子进程在无有效数据库、主密钥、App ID 或配置文件的环境执行，证明客户端不依赖服务端引导。该验证不访问真实网盘、NAS 或播放客户端。

持久请求另有隔离 PostgreSQL 贯通用例：真实 CLI 调用管理 API，验证同键重放、未分配运行时的等待与取消、不同任务拒绝访问，以及强制单次扫描生成受管 STRM。NAS 脚本回归检查原键复用、退出码透传、非法回执和等待参数；各批次实际执行结果见[项目状态](status.md)。

2026-12-04：新增 17 项 CLI 单元测试和 6 项子进程测试通过，包含无 Content-Length 的分块响应超限；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部通过（310 项通过，145 项真实数据库用例按规范忽略）。31 项本地文档链接及锚点核对通过。

## 恢复准入

恢复数据库并执行匹配迁移后、启动 core 前，为本次实际还原生成并保存一个新的非 nil UUID，使用 `vane prepare-recovery --restore-id <UUID>` 持久开启新代次的恢复保护。它是离线命令，只读数据库连接环境；参数错误在连接前以 2 退出，错误不回显参数。回执丢失复用原 ID，当前由同一 ID 建立的 held 状态幂等；历史、已开放或旧式无参代次的 ID 拒绝。无参命令保持旧行为，只用于接续已确认的同一次恢复，不能代表新的实际还原。

启动后可用 `vane admin recovery status` 查询，`vane admin --timeout-secs 120 recovery review` 核验，`vane admin --timeout-secs 120 recovery admit <epoch> <evidence_hash>` 明确接受当前观察并开放后台写入。后者会重新核验，不能通过重复提交旧摘要绕过状态变化。完整顺序、取消与处置边界见[恢复准入](recovery-admission.md)。

`requests retry` 的键为必填，回执丢失后复用同一新键；不能追加目录、模式或 force。待复核先取消并等待结算，事件批次/整理交接使用各自处置入口。规则见[原目标重试](library-requests.md#管理闭环与原目标重试)。
