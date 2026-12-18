# 115 操作事件协议验证（2026-12-03）

事件只用于发现线索。路径、父目录和文件身份须重新核实，不能凭事件或事件消失删除文件。现行处理见[目录核对](../features.md#目录核对)。

一个真实账号，专用空目录、一份空白文档及其副本、一份 55 字节 NFO。仅操作新建样本。Web 和 App 指 HTTP 接口，未操作手机 UI。

## 鉴权与读取接口

| 入口 | 本轮结果 |
| --- | --- |
| `GET https://proapi.115.com/android/behavior/detail?limit=N&offset=N` | 完整 Cookie 可读取，分页从 0 开始 |
| `GET https://webapi.115.com/behavior/detail?limit=N&offset=N` | 完整 Cookie 可读取 |
| 对以上入口仅发送有效 OpenAPI Bearer | App 返回业务码 `99`，Web 返回 `990001`，同一 Bearer 的 `/open/user/info` 成功，且确认和 Cookie 为同一账号 |

- 本轮扫码兑换 `alipaymini` 会话，响应包含 `UID`、`CID`、`SEID`、`KID`。首次仅保存前三项时两个事件入口拒绝鉴权，补全四项后可用。工具要求四项齐全，并原样保留其他 Cookie 字段。
- 这两个事件入口不能复用 OpenAPI Bearer。官方事件订阅、历史保留期限、严格游标契约均未得到确认。
- JSON 包装为 `state` + `data.list`。本轮字段包含 `id`、`type`、`file_id`、`parent_id`、`file_name`、`file_category`、`update_time` 等。`file_category=0` 为目录、`1` 为文件，移动事件两者都使用 `type=6`。外部 ID 按字符串保存。
- 原始响应还可能含 `pick_code` 等字段，观测工具只保存允许的分类、ID、时间和名称 SHA-256，不保存这些额外字段、不打印名称或凭据。
- 文档资料提到 Web 版前 10,000 条限制、App 版建议请求间隔超过 5 秒，本轮未压测上限。工具采用至少 5.1 秒间隔、20 秒请求超时、2 MiB 响应上限、禁止重定向，遇到失败立即留下未完成记录，避免反复冲击接口。

## 实测覆盖

首次观察上界包含请求、状态复核和约 5.2 秒主动等待，不能推算服务端 SLA。

| 操作来源与场景 | 事件 | 首次观察上界 | 结果 |
| --- | --- | --- | --- |
| Web 新建目录 | `17 new_folder` | 初始采样确认，未测延迟 | 四个初始目录均出现 |
| Web 文件改名 | `24 file_rename` | 6.61 s | 文件名变更且事件出现 |
| Web 文件移动 | `6 move_file` | 7.25 s | 事件出现 |
| App 文件改名 | `24 file_rename` | 6.61 s | 事件出现，服务器秒级时间略早于本机操作记录 |
| App 文件移动 | `6 move_file` | 6.92 s | 事件出现 |
| Web 文件复制 | `23 copy_file` | 7.51 s | 事件对应新的副本 ID |
| Web 目录改名 | `20 folder_rename` | 6.32 s | 事件出现 |
| Web 空目录移动 | `6 move_file` | 7.01 s | 事件出现 |
| Web 文件删除到回收站 | `22 delete_file` | 6.06 s | 事件出现 |
| Web 从回收站恢复该文件 | 无新增事件 | 28.20 s 观察期 | 精确文件 ID 恢复可见，原删除事件消失 |
| OpenAPI 文件改名 | `24 file_rename` | 6.94 s | `/open/ufile/update` 后文件名复核通过 |
| OpenAPI 文件移动 | `6 move_file` | 7.63 s | `/open/ufile/move` 后父目录复核通过 |
| App 对另一份副本改成不同的新名称 | `24 file_rename` | 6.97 s | 改名前后名称均核验，事件出现 |
| Web 上传接口上传 NFO | `2 upload_file` | 6.86 s | `sampleinitupload` + 对象存储上传成功，目录中出现文件 |
| Web 非空目录移动 | `6 move_file` | 7.03 s | 仅出现目录事件，子文件没有逐个新事件 |

首次 App 改名时，服务端时间比本地记录约早 1 秒，按本机秒数筛选会漏掉新 ID。同名操作没有产生新事件。

## 分页和历史记录

- 同一事件的名称和父目录会改变。再次改名或移动可令同类旧记录消失，删除后只剩删除记录，恢复后删除记录也可能消失。
- 移动含 NFO 的目录只产生该目录的事件，需要核对子树。同秒事件按 ID 区分并重叠回看。
- `offset/limit` 的位置会随新事件、删除和恢复变化。未确认快照或稳定游标，中断后须重新读取。

本轮以每页 2 条、最多 1 页制造未完成采样，确认完成检查点没有前进，关闭并重新打开观测数据库后从第一页重拉，6 页读到 11 个事件，与随后每页 100 条的同时间窗结果一致。这个静态窗口验证不证明网盘持续变化时 offset 分页无遗漏，HTTP 429、失败中断、重复页、乱序页和不同账号拒绝混用由离线 Mock 覆盖。

未测试：历史保留时长、极大量事件、长时间离线、所有上传客户端、接收分享、目录整树删除与恢复、大批量操作、实际手机 UI，以及故意触发真实限流。恢复无事件的结论限定于本轮观察窗口。

`complete=true` 仅表示本次遍历到达请求时间边界或空页，**不代表上游记录完整**。`disappeared_from_results` 仅表示事件不再出现在此次结果中，不等价于文件删除。工具不自动更改时间窗、不根据采样结果执行同步。

## 证据与来源

工具：[open115_events_probe.py](../../deploy/tests/open115_events_probe.py)，Python 3.9+ 标准库，离线测试：[test_open115_events_probe.py](../../deploy/tests/test_open115_events_probe.py)。工具只有只读网络采样和本地标记/比较，不含网盘写入或删除接口。

- [p115client 客户端协议定义](https://github.com/ChenyangGao/p115client/blob/main/p115client/client.py)：`life_behavior_detail`、`life_behavior_detail_app`、扫码登录和文件操作接口。
- [p115client 事件工具说明](https://github.com/ChenyangGao/p115client/blob/main/p115client/tool/life.py)：事件类型及已知局限。部分旧注释称改名/复制不记录，本轮已实际观察到，故未直接沿用该结论。
- 2026-12-03 下载参考文件的 SHA-256：`client.py` 为 `020e79b3ec30552795b23b6778a117cd88c0ba095fb1366d95904ed0ab5343e5`，`tool/life.py` 为 `b3d2941ae41517e33b13fbf5f90ad16c56a5786aa40f18ddb0c9dc2d4e57c86e`。上游 `main` 可变，哈希用于辨认本轮阅读版本，不视为官方完整性契约。
