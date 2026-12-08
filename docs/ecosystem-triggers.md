# MoviePilot / 115 转存机器人接入

更新日期：2026-12-08。以下为本地原型 R4 第五批契约，尚未发布部署。新接入和旧集成迁入均使用[受限持久入库请求](library-requests.md)：任务专用凭据、稳定幂等键、固定目录身份、持久等待、原调用方查询及取消。

## MoviePilot 整理完成 / 转存机器人完成回调

管理员通过 `POST /api/v1/sync-tasks/{task_id}/webhook-clients` 为一个同步任务签发调用凭据，将一次性返回的 token 保存到接入方受保护的配置。每个凭据只允许该任务的子目录；同任务的不同凭据也不能查询或取消彼此的请求。管理 Token、浏览器 Cookie 和旧 `VANE_WEBHOOK_SECRET` 均不能代替该凭据。

上游支持自定义 HTTP 请求时配置：

```text
Method: POST
URL: http://<VANE_ADMIN_HOST>:19799/api/v1/library/requests
Authorization: Bearer <任务专用调用凭据>
Idempotency-Key: <完成事件的稳定唯一键>
Content-Type: application/json
```

JSON body（使用网盘目标目录变量，不使用 NAS 本地路径）：

```json
{"path":"Shows/Series/Season 1"}
```

任务由凭据确定，body 不接受 `task_id` 或 `force`。path 可以是任务根内的相对子目录，或位于该任务根内的网盘绝对子目录；拒绝任务根、空路径、点段、反斜杠和越界路径。停用任务不能受理新 Webhook，请先由管理员启用任务。需要根扫描或一次强制运行时，使用独立的[管理 CLI](admin-cli.md)和[管理脚本](../deploy/admin_request.py)。

MoviePilot 在整理完成后填写归档目录，转存机器人在确认转存完成后填写保存目录；等待网盘索引可见后再发送。若只给文件路径，可用脚本的 `--parent-of-file` 取父目录。只有 file_id 而没有目录输出的上游继续使用事件发现，不能把文件 ID 当成路径。

202 表示请求已持久保存，保存 `request_id` 后查询 `GET /api/v1/library/requests/{request_id}`；预分配的 run_id 尚不保证运行行存在。回执丢失、网络异常或重试时必须用原凭据、原键和原路径；相同键返回原身份及原结果，不重新定位替代目录。同键不同路径返回 409。不同完成事件使用不同键；不能每次重试生成随机键，也不能永久使用一个固定键代表多个事件。幂等键为 1–128 字节可见 ASCII。

若上游不能提供可复用的事件身份或自定义幂等请求头，先在接入脚本中持久保存键，再提交；不得通过旧接口回退。更换为另一个凭据会改变幂等和结果归属，旧凭据撤销后由管理员查询或取消遗留请求，不自动把旧请求转给新凭据。

控制台“系统设置 → 定点入库联调”也使用任务专用凭据、目录和调用方已保存的幂等键。提交时立即清空凭据输入，失败后保留本页的键与路径；成功后打开持久请求详情，尚未分配运行时不查询运行。刷新或离开页面后由调用方重新填写已保存的原键，凭据不进入浏览器持久存储。

## NAS 脚本模板

[deploy/trigger_path.py](../deploy/trigger_path.py) 使用 Python 3，不依赖额外包。`VANE_TRIGGER_URL` 是服务的 origin，默认 `http://127.0.0.1:19799`；不接受用户信息、路径前缀、query 或 fragment。任务专用 token 通过 `VANE_LIBRARY_TOKEN` 进程环境提供，不放入命令行、仓库或输出。脚本不读取旧共享密钥，不自动重试。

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

`submit/show/cancel` 成功返回 0，输出固定的 request_id、run_id、task_id、state、issue 和 cancel_requested。未知字段和远端错误体不输出；响应最多 64 KiB，禁止重定向，并检查查询身份及等待中的任务归属。提交不自动等待，取消成功只表示持久记录取消，仍须等待最终结算。

| wait 退出码 | 含义 |
| --- | --- |
| 0 | 持久请求 succeeded |
| 3 | failed |
| 4 | cancelled |
| 5 | needs_review；处理原因后显式取消原请求并用新键提交 |
| 6 | 客户端期限到达；输出 outcome=timed_out 和最后一次请求快照（未取得响应时为 null），请求继续保留 |

参数语法错误返回 2，网络、HTTP、回包或身份校验错误返回 1。HTTP 错误只输出状态码，其他错误输出固定信息。等待默认 300 秒、轮询 2 秒；期限可设为 0.001–86400 秒，轮询为 0.1–60 秒。waiting/running 持续查询请求状态；运行已完成而请求未结算也不会提前报成功。客户端退出或超时不隐式取消，取消不回滚已完成文件操作。

401 表示凭据不可用，404 表示该凭据不能访问目标请求，409 表示同键冲突或当前绑定不允许受理，429 表示入口/请求容量限制。解决原因后用原键重试原事件；明确新工作才用新键。忙碌或冷却发生在已受理工作执行时，保留请求等待，不要求反复重新提交。

## 旧接口接入

本地原型中的 `POST /api/v1/sync/trigger-path` 已退役，固定返回 `410 webhook_retired` 和新接口提示。它不读取 body、鉴权凭据或数据库，不分配请求/运行，也不续跑任何旧暂停工作；恢复保护期间同样返回迁移提示。没有 HTTP 重定向或共享密钥到新凭据的自动转换。

旧版本的 `task_id/path/force` 模板和 `trigger_path.py --task-id ... --path ...` 命令须按上文迁入。新脚本拒绝旧参数，避免把原共享密钥或强制运行选项隐式带入受限请求。`webhook_secret`、`VANE_WEBHOOK_SECRET`、`--webhook-secret` 暂保留配置解析但不再授予访问，可从接入配置移除；新 token 仅保存在调用方配置与数据库摘要中。

本批没有数据库迁移，也不转换或删除旧运行、检查点、凭据或受管文件。旧无请求的暂停运行继续阻止新请求执行，需管理员显式取消后提交新请求；新入口不能借旧运行实现续跑。已发布旧版本仍按[重设计前基线](reference/architecture-baseline.md#72-凭据加密密文信封与控制面鉴权)运行，必须配套更新服务、脚本、凭据和回调模板；不能向旧服务发送新契约后宣称持久受理。真实实例切换另按明确范围执行，本批仅进行隔离数据库与离线 HTTP 验证。
