# NAS 管理 CLI（2026-12-04）

`vane admin` 使用现有 all/core 的 Admin REST API，适合 NAS 定时任务和 SSH 运维。客户端只读取管理地址和 Admin Token，不启动监听器、不连接数据库、不读取主密钥或服务端 TOML，也不需要 115 App ID。源码构建或容器镜像须包含本次提交；完整命令帮助为 `vane admin help`。

## 连接与鉴权

地址优先级为 `--url` > `VANE_ADMIN_URL` > `http://127.0.0.1:19799/`。`--url` 和 `--timeout-secs` 放在命令之前；HTTP(S) 地址可带反代基础路径，例如 `https://nas.example.com/vane/`，API 会请求该路径下的 `api/v1/...`。地址不接受用户名、密码、查询串或片段。

令牌只从 `VANE_ADMIN_TOKEN` 环境变量读取，须为非空、无空白的可打印 ASCII；没有令牌命令行参数。直接运行时由进程环境或密钥管理器提供，不把密钥写入命令历史。容器内执行可沿用服务已有环境：

```bash
docker compose exec -T vane vane admin overview
docker compose exec -T vane vane admin tasks list
docker compose exec -T vane vane admin playback-stats
```

这些命令面向 all/core 的管理端口；独立 proxy 的运维端口没有管理 API。若部署改了 Admin 端口，显式传 `--url` 或为客户端设置 `VANE_ADMIN_URL`；该变量不改变服务端监听地址。

每次 HTTP 请求默认总超时 15 秒，`--timeout-secs` 可设 1–120，连接超时最多 3 秒。响应正文最多 8 MiB，JSON 超限或无法解析均失败。禁止跟随重定向，写请求不自动重试；网络失败、响应读取失败或超时后，服务端可能已受理写入，应先查看任务或运行状态。

## 命令与输出

| 命令 | 现有 API / 行为 |
| --- | --- |
| `overview` / `nodes` / `playback-stats` | 查询总览、活跃代理节点、进程生命周期播放统计 |
| `accounts list` / `accounts show UUID` | 查询账号及配额、事件摘要，输出不含网盘凭据 |
| `servers list` / `servers show UUID` | 查询媒体实例与路由配置，输出不含 API Key |
| `tasks list` / `tasks show UUID` | 查询任务、同步策略和运行摘要 |
| `tasks enable UUID` / `tasks disable UUID` | PATCH 任务 enabled；不取消当前运行 |
| `tasks run UUID --mode INCREMENTAL` | 受理增量同步或恢复既有暂停运行；不能传目录 |
| `tasks run UUID --mode FULL --directory DIR` | 手动扫描任务内相对目录；`/` 明确选择任务根，暂停 FULL 只允许同目录续扫 |
| `runs list [--task UUID] [--status STATUS] [--mode MODE] [--before UUID] [--limit N]` | 原有稳定游标分页，默认 20 条、1–200；不会自动抓取所有历史 |
| `runs show UUID` / `runs cancel UUID` | 查询详情 / 按运行 ID 请求安全停止；取消受理不代表已结束 |
| `runs wait UUID [--poll-secs N] [--wait-secs N]` | 轮询指定运行至终态；默认每 2 秒查询、最多等待 300 秒 |
| `prewarm show TASK_UUID` / `prewarm run TASK_UUID` | 查询预热 / 按已保存策略入队一次；仍遵守 P2 让步、间隔与 NFO Saver 边界 |

触发同步必须显式给 `--mode`，只能为 `FULL` 或 `INCREMENTAL`。目录不允许空、绝对路径（除 `/`）、`.`、`..`、空段、末尾 `/` 或控制字符。停用任务显式加 `--force` 可运行一次，不改变任务开关；R3 [退役任务](resource-lifecycle.md)永久拒绝运行，`--force` 不得绕过。任务锁、暂停运行优先级、账号授权、配额及删除门控均由现有服务端执行；用返回的 `mode` 和 `run_id` 确认实际恢复对象。

运行筛选的 STATUS/MODE 使用领域规范值，如 `RUNNING`、`PAUSED_COOLDOWN`、`COMPLETED`、`ABORTED_ERROR`、`DELETE_FROZEN`、`CANCELLED` 及 `FULL`、`INCREMENTAL`、`PATH_TRIGGER`、`EVENT`、`FILE_REPAIR`。重复参数、未知参数、非法 UUID 或越界数字直接拒绝。

正常请求在 stdout 输出一个紧凑 JSON 值，可交给 `jq`，保留 API 的字符串 ID 和大整数计数。客户端另对凭据字段及响应中回显的 Admin Token 脱敏。stderr 只输出固定错误、HTTP 状态及已知错误码，不打印远端错误消息、响应原文、请求地址或 Location。

| 退出码 | 含义 |
| --- | --- |
| 0 | HTTP 请求成功；`runs wait` 则必须观察到 `COMPLETED` |
| 1 | 配置/HTTP/响应错误、等待期限到达，或运行进入其他终态 |
| 2 | 参数错误，未发送请求 |

HTTP 202 仅表示已受理。`runs wait` 会继续等待 `RUNNING` 和 `PAUSED_COOLDOWN`，不会主动恢复暂停 FULL。轮询间隔为 1–60 秒，等待期限为 1–86400 秒；等待期限也覆盖在途 HTTP 请求。期限到达时若已有快照则输出最后一条运行，随后 stderr 提示并以 1 退出；若尚无快照，stdout 为空。HTTP/协议错误也以 1 退出，stdout 为空。CLI 超时或退出不会取消服务端运行。`COMPLETED` 表示运行结束，仍应查看失败、冲突和修复跳过计数判断逐文件结果。

## NAS 脚本示例

以下脚本使用容器已有 Admin Token，显式选择一个任务；`TASK_ID` 替换为任务列表中的 UUID。需要宿主安装 `jq`。写入成功后等待返回的实际运行 ID，不把受理响应误作同步完成：

```bash
#!/bin/sh
set -eu
TASK_ID=019ea40d-5810-7000-8000-000000000001
accepted=$(docker compose exec -T vane vane admin tasks run "$TASK_ID" --mode INCREMENTAL)
run_id=$(printf '%s\n' "$accepted" | jq -er '.run_id')
docker compose exec -T vane vane admin runs wait "$run_id" --wait-secs 1800
```

手动扫描子目录和排队预热：

```bash
docker compose exec -T vane vane admin tasks run "$TASK_ID" --mode FULL --directory '电视剧/新剧'
docker compose exec -T vane vane admin prewarm run "$TASK_ID"
```

新入库自动定向预热仍使用[任务自动预热开关](operations-p1.md#新入库自动预热)，一次手动预热执行已保存的扫描策略。上游目录回调继续使用[独立 Webhook 密钥和发送模板](ecosystem-triggers.md)。账号扫码、修改完整配置、删除审批与文件修复仍由管理台或对应 REST API 完成。

## 验证边界

离线 HTTP Mock 和真实 CLI 子进程覆盖命令映射、扫描范围、Unicode 目录、鉴权、反代路径、大整数字符串、脱敏、拒绝重定向、请求/等待超时、暂停后完成及各终态退出码。子进程在无有效数据库、主密钥、App ID 或配置文件的环境执行，证明客户端不依赖服务端引导。该验证不访问真实网盘、NAS 或播放客户端。

2026-12-04：新增 17 项 CLI 单元测试和 6 项子进程测试通过，包含无 Content-Length 的分块响应超限；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部通过（310 项通过，145 项真实数据库用例按规范忽略）。31 项本地文档链接及锚点核对通过。

## 恢复准入

恢复数据库并执行匹配迁移后、启动 core 前，使用 `vane prepare-recovery` 持久开启恢复保护。启动后可用 `vane admin recovery status` 查询，`vane admin --timeout-secs 120 recovery review` 核验，`vane admin --timeout-secs 120 recovery admit <epoch> <evidence_hash>` 明确接受当前观察并开放后台写入。后者会重新核验，不能通过重复提交旧摘要绕过状态变化。完整顺序、取消与处置边界见[恢复准入](recovery-admission.md)。
