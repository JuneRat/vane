# 115 操作事件协议验证（2026-12-03）

状态：**真实账号协议验证完成；已实现事件读取与扫码适配器**。历史 `v0.3.0` 封板范围不改写，生产事件队列与目录核对将在后续变更接入。

## 1. 结论

115 的生活操作记录能够提供新增、改名、移动、复制和删除的线索，适合在现有时间增量之外增加“事件发现 → 定点复核”，降低全量扫描频率。**它不是完整、不可变、保证不丢失的变更日志，不能直接取代全部全量对账，也不能按事件直接删本地文件。**

本轮证据为一个真实账号、专用空目录、一份新建空白文档及其副本、一份上传的 55 字节 NFO。写操作全部限定在本轮创建并逐次复核祖先链的对象上；未操作已有媒体库。Web/App 表示对应 HTTP 接口，不等于实际浏览器或手机 UI。手机操作按用户要求跳过。

## 2. 鉴权与读取接口

| 入口 | 本轮结果 |
| --- | --- |
| `GET https://proapi.115.com/android/behavior/detail?limit=N&offset=N` | 完整 Cookie 可读取；分页从 0 开始 |
| `GET https://webapi.115.com/behavior/detail?limit=N&offset=N` | 完整 Cookie 可读取 |
| 对以上入口仅发送有效 OpenAPI Bearer | App 返回业务码 `99`，Web 返回 `990001`；同一 Bearer 的 `/open/user/info` 成功，且确认和 Cookie 为同一账号 |

- 本轮扫码兑换 `alipaymini` 会话，响应包含 `UID`、`CID`、`SEID`、`KID`。首次仅保存前三项时两个事件入口拒绝鉴权；补全四项后可用。工具要求四项齐全，并原样保留其他 Cookie 字段。
- 这证明**这些已知事件入口不能复用 Vane 现有 OpenAPI Bearer**，不证明整个开放平台永远没有其他事件接口。官方事件订阅、历史保留期限、严格游标契约均未得到确认。
- JSON 包装为 `state` + `data.list`。本轮字段包含 `id`、`type`、`file_id`、`parent_id`、`file_name`、`file_category`、`update_time` 等。`file_category=0` 为目录、`1` 为文件；移动事件两者都使用 `type=6`。外部 ID 按字符串保存。
- 原始响应还可能含 `pick_code` 等字段，观测工具只保存允许的分类、ID、时间和名称 SHA-256；不保存这些额外字段、不打印名称或凭据。
- 文档资料提到 Web 版前 10,000 条限制、App 版建议请求间隔超过 5 秒；本轮未压测上限。工具采用至少 5.1 秒间隔、20 秒请求超时、2 MiB 响应上限、禁止重定向，遇到失败立即留下未完成记录，避免反复冲击接口。

## 3. 实测覆盖矩阵

这里的时间是**操作发起到首次观察到事件的上界**，包含 API 响应、文件状态复核及约 5.2 秒主动等待，不是精确的服务端推送延迟或 SLA。

| 操作来源与场景 | 事件 | 首次观察上界 | 结果 |
| --- | --- | --- | --- |
| Web 新建目录 | `17 new_folder` | 初始采样确认，未测延迟 | 四个初始目录均出现 |
| Web 文件改名 | `24 file_rename` | 6.61 s | 文件名变更且事件出现 |
| Web 文件移动 | `6 move_file` | 7.25 s | 事件出现 |
| App 文件改名 | `24 file_rename` | 6.61 s | 事件出现；服务器秒级时间略早于本机操作记录 |
| App 文件移动 | `6 move_file` | 6.92 s | 事件出现 |
| Web 文件复制 | `23 copy_file` | 7.51 s | 事件对应新的副本 ID |
| Web 目录改名 | `20 folder_rename` | 6.32 s | 事件出现 |
| Web 空目录移动 | `6 move_file` | 7.01 s | 事件出现 |
| Web 文件删除到回收站 | `22 delete_file` | 6.06 s | 事件出现 |
| Web 从回收站恢复该文件 | 无新增事件 | 28.20 s 观察期 | 精确文件 ID 恢复可见；原删除事件消失 |
| OpenAPI 文件改名 | `24 file_rename` | 6.94 s | `/open/ufile/update` 后文件名复核通过 |
| OpenAPI 文件移动 | `6 move_file` | 7.63 s | `/open/ufile/move` 后父目录复核通过 |
| App 对另一份副本改成不同的新名称 | `24 file_rename` | 6.97 s | 改名前后名称均核验，事件出现 |
| Web 上传接口上传 NFO | `2 upload_file` | 6.86 s | `sampleinitupload` + 对象存储上传成功，目录中出现文件 |
| Web 非空目录移动 | `6 move_file` | 7.03 s | 仅出现目录事件，子文件没有逐个新事件 |

采集中的两个判据已纠正：第一轮以 `event.update_time >= 本机操作时间秒` 判断 App 改名时出现假阴性，完整快照证明新事件 ID 已出现，时间相差约 1 秒。另一轮对副本请求原名称，属于同名操作，没有新事件；随后换成不同名称重测通过。**最终结果以事件 ID 对照和实际文件状态为准，不能拿本机时间做唯一过滤条件。**

## 4. 对同步设计有影响的实测事实

1. **历史可变**：同一事件 ID 的 `file_name`、`parent_id` 会随着后续改名或移动变化。事件携带的路径信息不能作为操作当时的旧路径，也不能用于直接落盘。
2. **历史会被替换或移除**：同一文件再次改名或移动后，之前同类操作记录在新快照中消失；文件删除后，该文件此前的改名、移动记录也消失，只剩删除记录。恢复后删除记录消失，本轮没有读到独立恢复事件。两次轮询之间完成“新建 → 删除 → 恢复”等操作时，不能假定还能追溯完整过程。
3. **目录事件不展开后代**：移动一个含 NFO 的目录只增加该目录的移动事件。因此必须标记受影响子树，不能只处理事件中的单个 ID。
4. **时间有偏差、事件同秒发生**：既要保留同秒的不同事件 ID，也要重叠回看，不能按本机时间或 `<= 上次秒数` 丢弃事件。
5. **偏移不是稳定游标**：本轮读取到的是 `offset/limit` 列表，没有确认服务端快照或可靠 sequence token。删除、恢复、新事件都可能改变分页位置，不应在长时间中断后简单从旧 offset 继续。

本轮以每页 2 条、最多 1 页制造未完成采样，确认完成检查点没有前进；关闭并重新打开观测数据库后从第一页重拉，6 页读到 11 个事件，与随后每页 100 条的同时间窗结果一致。这个静态窗口验证不证明网盘持续变化时 offset 分页无遗漏；HTTP 429、失败中断、重复页、乱序页和不同账号拒绝混用由离线 Mock 覆盖。

未测试：历史保留时长、极大量事件、长时间离线、所有上传客户端、接收分享、目录整树删除与恢复、大批量操作、实际手机 UI，以及故意触发真实限流。恢复无事件的结论限定于本轮观察窗口。

## 5. 工具与复跑

工具：[open115_events_probe.py](../deploy/tests/open115_events_probe.py)，Python 3.9+ 标准库；离线测试：[test_open115_events_probe.py](../deploy/tests/test_open115_events_probe.py)。工具只有只读网络采样和本地标记/比较，不含网盘写入或删除接口。

Cookie 存在本机 `target/spike/events/115.cookie`，所有者须为当前用户、权限 `0600`，拒绝符号链接、其他用户可读的文件以及缺少 `KID` 的凭据。不要把 Cookie 放进命令行参数、聊天或文档。观测数据库绑定账号指纹，切换账号必须使用新数据库。

```bash
# 同一轮比较使用相同起点；--since 是包含边界的 Unix 秒。
# 用同一 shell 变量可以避免两次采样的时间窗不一致。
probe_since=$(python3 -c 'import time; print(int(time.time()) - 600)')
python3 deploy/tests/open115_events_probe.py sample --since "$probe_since"
python3 deploy/tests/open115_events_probe.py sample --since "$probe_since"

# 用上面输出的 poll_id 替换两个编号，仅比较同端点、同时间窗的完整采样。
python3 deploy/tests/open115_events_probe.py compare --before 1 --after 2
python3 deploy/tests/open115_events_probe.py summary
python3 -m unittest discover -s deploy/tests -p 'test_open115_events_probe.py' -v
```

`complete=true` 仅表示本次遍历到达请求时间边界或空页，**不代表上游记录完整**。`disappeared_from_results` 仅表示事件不再出现在此次结果中，不等价于文件删除。工具不自动更改时间窗、不根据采样结果执行同步。

本机实验材料位于忽略目录 `target/spike/events/`：`observations.sqlite` 为脱敏事件快照，`fixture.json` 为测试对象和操作时间，`report.json` 为结果汇总，`pagination-result.json` 为分页/重启结果，`bearer-event-check.json` 为鉴权对照。凭据、一次性上传票据和登录二维码不纳入版本控制。

收尾已重新完整列举测试树，确认 8 个对象均属于本轮创建清单后，将整个测试目录移入回收站，并核实回收站记录；没有永久删除或清空回收站。清理结果见本机 `cleanup-result.json`。14 个离线测试通过，涵盖完整 Cookie、跨账号隔离、ID 精度、响应脱敏、时钟偏差、历史变化、失败/截断、分页重启和私有文件权限；这部分为协议观测工具的验证记录；后续生产实现及数据库迁移另按工程门禁验证。

## 6. 协议参考

仅参考协议字段，观测工具独立编写，不依赖或复制第三方实现。

- [p115client 客户端协议定义](https://github.com/ChenyangGao/p115client/blob/main/p115client/client.py)：`life_behavior_detail`、`life_behavior_detail_app`、扫码登录和文件操作接口。
- [p115client 事件工具说明](https://github.com/ChenyangGao/p115client/blob/main/p115client/tool/life.py)：事件类型及已知局限。部分旧注释称改名/复制不记录，本轮已实际观察到，故未直接沿用该结论。
- 2026-12-03 下载参考文件的 SHA-256：`client.py` 为 `020e79b3ec30552795b23b6778a117cd88c0ba095fb1366d95904ed0ab5343e5`；`tool/life.py` 为 `b3d2941ae41517e33b13fbf5f90ad16c56a5786aa40f18ddb0c9dc2d4e57c86e`。上游 `main` 可变，哈希用于辨认本轮阅读版本，不视为官方完整性契约。
