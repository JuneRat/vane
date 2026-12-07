# MoviePilot / 115 转存机器人接入

本地原型 R1 已提供[持久入库请求](library-requests.md)：为单个任务签发受限凭据，使用稳定 Idempotency-Key 受理目录，忙碌时持久等待，并由调用方查询或取消自己的请求。新接入优先按该文档配置。该增量尚未发布部署。

下面保留旧接口和 `deploy/trigger_path.py` 的行为，供已有版本接入使用；它们不会自动获得新接口的请求语义。

## 旧接口接入

Vane 旧接口使用 `POST /api/v1/sync/trigger-path` 接收目录路径，不按未知字段猜测扫描范围，不启用自动 FULL 根扫描。

## MoviePilot 整理完成 / 转存机器人完成回调

在上游支持自定义 HTTP 请求的通知/整理完成动作中填写：

```text
Method: POST
URL: http://<VANE_ADMIN_HOST>:19799/api/v1/sync/trigger-path
Authorization: Bearer <独立 VANE_WEBHOOK_SECRET>
Content-Type: application/json
```

JSON body 模板（替换 `<远端目标目录>` 为上游提供的远端目录变量，不替换成 NAS 本地挂载路径）：

```json
{"task_id":"<VANE_TASK_UUID>","path":"<远端目标目录>"}
```

MoviePilot 的整理完成操作将网盘目标目录填入 path；115 转存机器人在确认转存完成后填入保存目标目录。需要等待目录索引可见后发送，202 是受理，不代表扫描已完成。若上游只提供文件路径，使用下面脚本的 `--parent-of-file`，避免误将文件作为目录。若工具仅支持固定 JSON，则为固定保存目录配置模板。原生载荷没有目录或只给 file_id 的版本不直接接入：通过已有事件源发现，或先在上游配置目录输出。

path 可相对指定任务根（例如 `Shows/Series/Season 1`）或为网盘绝对目录（例如 `/Media/Shows/Series/Season 1`）。省略 task_id 时，绝对路径须能唯一匹配最长任务根；相同根的多个账号须明确 task_id。拒绝空路径、任务根、`..` 或越界路径。默认拒绝停用任务；明确需要时才设置 `force:true`。

## NAS 脚本模板

把 `deploy/trigger_path.py` 用 Python 3 执行，独立 Webhook 密钥保存在本机受保护的环境文件，再载入进程环境。不要把密钥写入命令行、仓库或输出。

```sh
export VANE_TRIGGER_URL=http://127.0.0.1:19799
# VANE_WEBHOOK_SECRET is supplied by the local service environment.
python3 deploy/trigger_path.py --task-id '<TASK_UUID>' --path 'Shows/Series/Season 1'
python3 deploy/trigger_path.py --task-id '<TASK_UUID>' --path '/Media/Shows/Series/Episode.mkv' --parent-of-file
```

脚本禁止跟随重定向，最多读取 64 KiB 回包，成功只输出 `accepted` 和 run_id；错误只输出固定信息或 HTTP 状态码。保持现有入站限速、任务锁、暂停续扫优先级、配额与作用域校验。重复请求返回 409 时稍后重试；429 按服务端 Retry-After 等待；不要高频轮询重新发送。需要确认结果时用独立管理凭据查询 `GET /api/v1/sync-runs/{run_id}`。

NAS 管理脚本可直接使用现有 REST API（账号/任务/预热/运行停止、备份脚本），本阶段没有另建管理 CLI 配置事实源。
