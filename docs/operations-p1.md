# 日常使用增强（2026-12-04，P1）

## 任务同步策略

任务高级设置/API 的 `sync_options` 保存排除目录名、排除文件名、`min_video_bytes`、`download_nfo`、`download_subtitles`、`download_images`。默认无排除规则、最小视频 10 MiB、三类元数据均下载。可设 `@eaDir`、`Extras`、`花絮`、`*预告片*`；只匹配单个名称，不接受路径。大小写不敏感，`*` 表示任意字符序列，`?` 表示一个 Unicode 字符。每类最多 64 条、每条最多 128 字符，最小体积为 0–1 TiB。

设置适用于 FULL、EVENT、INCREMENTAL、PATH_TRIGGER 和定点修复。目录规则检查所有祖先；即使直接扫描排除子树也不列举它。排除的既有受管文件保持原文件、缺失计数与删除状态；关掉下载开关不会移除已经下载的元数据。若本地 Emby/TMM 负责刮削，可关闭三项下载，保留 `.strm` 生成。显式删除审批仍属于管理员操作。

POST/PATCH 任务时整个 `sync_options` 省略表示使用默认/保留现值；传入对象表示整体替换，遗漏的子字段恢复默认。迁移 `0011` 为旧任务填充 `{}`，还原时经过相同领域校验。

任务高级设置可对未保存的过滤草稿执行[规则样例试跑](rule-previews.md)：输入相对目录、文件名和字节数，返回纳入/跳过及命中原因。只求值手动样例，不扫描远端或推进同步状态。

## 原生通知

设置 `VANE_ALERT_WEBHOOK_URL`（完整接收地址）、`VANE_ALERT_FORMAT` 和可选 `VANE_ALERT_RECIPIENT`。支持 TOML 同名小写配置，SIGHUP 热生效；接收地址为空关闭发送。URL、收件人和接收回包不进入日志。机器人密钥可放启动配置，或经全局设置加密保存到数据库；接口只显示是否配置。管理台支持先保存、再测试接收器，来源、重载、恢复和回执边界见 [日常策略设置](admin-policies.md)。

| 格式 | 完整接收地址示例（占位值） | 收件人 | 成功回执 |
| --- | --- | --- | --- |
| `webhook`（默认） | 自己的 HTTP(S) JSON 接收器 | 不使用 | HTTP 2xx |
| `telegram` | `https://api.telegram.org/bot<TOKEN>/sendMessage` | 必填 chat_id，支持负数群 ID | `ok: true` |
| `feishu` | 飞书自定义机器人的完整 webhook | 不使用 | `code: 0` 或旧 `StatusCode: 0` |
| `wecom` | 企业微信群机器人的完整 webhook | 不使用 | `errcode: 0` |
| `dingtalk` | 钉钉自定义机器人的完整 webhook | 不使用 | `errcode: 0` |
| `bark` | `https://api.day.app/push` 或自建服务 `/push` | device_key | `code: 200` |
| `gotify` | `https://gotify.example/message?token=<APP_TOKEN>` | 不使用 | 正整数 `id` |

原生格式以中文摘要发送待审批数量/凭据到期与操作提示，文本不超过 1800 UTF-8 字节。飞书/钉钉可配置包含 `Vane` 的关键词机器人；本版本不生成签名校验字段。无需中转服务。通用 Webhook 保留原 JSON 契约；原生格式还检查业务回执，HTTP 200 的业务拒绝不会登记成功。回包最大 64 KiB。既有 24 小时冷却、15 分钟领取期限、最多三次传输重试保持不变。

## 播放分流与网络适配

`VANE_PLAYBACK_RULES` 为 JSON 数组，TOML 可用 `[[playback_rules]]`。例：

```json
[
  {"action":"origin","clients":["Legacy Player"],"user_agents":["legacy"],"user_ids":["<USER_ID>"],"source_cidrs":["192.168.1.0/24"]},
  {"action":"redirect"}
]
```

首条匹配生效，类别之间 AND、同类列表 OR。`clients` 对 MediaBrowser Client 名大小写不敏感精确匹配，UA 为大小写不敏感子串，用户 ID 精确匹配，CIDR 支持 IPv4/IPv6。空条件匹配全部；未匹配默认 302。最多 64 条，每类最多 64 值。客户端/UA 只是路由提示。用户身份使用真实客户端 Token 请求 Emby `/emby/Users/Me` 或 Jellyfin `/Users/Me`，忽略客户端声称的 UserId；身份失败返回 502。用户缓存与层 2 授权同 TTL，策略或服务器更换时失效。

策略仅在 Token、条目权限预言机与任务绑定作用域均通过后决定托管 Direct Play/下载走 302 还是原样透传回源。转码/HLS、本地版本和外部 `.strm` 继续沿用原协议处理。回源策略会让媒体服务器读取文件，须计入其网络负载。字幕接口透传媒体服务器，内嵌字幕提取仍取决于媒体服务器能力。

`VANE_DIRECT_LINK_REWRITES`（TOML `[[direct_link_rewrites]]`）例：

```json
[{"from_host":"cdn.example","to_base":"https://relay.example/115"}]
```

最多 32 条，仅匹配完整源域名；目标 HTTP(S) base 可带路径前缀，不能带用户名、密码、查询或 fragment。请勿在前缀中放密钥。保持原始签名路径/查询串与解析时客户端 UA，不尝试绕过 115 的 IP 校验。反代须自行正确转发 Host、Range 与 UA，并使用与解析条件一致的出口；简单换域名无法保证解除跨出口 403。Vane 的两层鉴权在改写之前完成。无数据库覆盖时配置 SIGHUP 生效；也可从全局设置保存有序规则及改写，覆盖启动配置并显示 core 与活跃 proxy 的应用确认；旧 proxy 拒绝新增策略字段，因此升级时先升级 proxy，再升级 core。

## 新入库自动预热

任务预热设置增加独立的 `auto_new`（默认 false），与定时 `enabled` 分开。开启后只为 EVENT/INCREMENTAL/PATH_TRIGGER 新导入或恢复的受管视频记录预热意向，不给已有 ACTIVE 文件、移动文件或 FULL 全量入库补队列。意向在 WRITING 文件落盘之前持久化，各绑定媒体服务器独立排队。

媒体库成功接受刷新后，当前批次获得回执并等待至少 30 秒；刷库 204 是受理信号，发现尚未完成时继续等待。没有回执的意向每 5 分钟重新请求合并刷库。进程退出后队列、发现偏移和请求期限保留。每次仅查询一个有界媒体库页（最多 `min(max_items,100)`），按实际受管 `.strm` 路径精确筛选；只向本次新文件的托管 MediaSource 发送 PlaybackInfo。未找到时持久化偏移，至库尾后稍后重查。

预热共用 Prewarm 会话锁、账号 P2 让步与每任务请求间隔；发请求前写入下一期限，防止崩溃后连发。任务/账号/绑定/策略代次变化立即停止后续操作。失败每 5 分钟重试，重复协议错误最多六次后结束该意向并记录固定错误，可手动定时预热补查。保存策略取消旧自动意向，开启自动预热不回扫现有库。面板显示 `automatic_pending`。队列包含于整库备份。

Vane 不写 NFO。MediaInfo 请求可能触发 Emby/Jellyfin NFO Saver，仍遵守 [已实测的保存器边界](mediainfo-prewarm.md)。

## 事件核对联动

待核对提示可通过 `GET /api/v1/sync-tasks/{id}/events/{job}/directory` 查询提示父目录的当前网盘祖先链。按任务根 ID 校验范围，改名后返回最新相对路径，并填入“手动扫描目录”；仍需管理员确认并按扫描按钮。删除/无法解析/移出任务根的父目录返回错误，使用目录选择器处理。提示的父目录为观察时位置，文件后续移动不代表此目录就是文件当前父目录。

`POST .../events/batch` 接受 `{"ids":["<UUID>"],"action":"retry"|"dismiss"}`，1–100 项，去重后单条 SQL 执行。仅处理该任务里非 pending 的提示，dismiss 还要求 needs_review；并发到达的新 pending 不会被移除，响应给出 changed/skipped。批量操作不修改文件或删除审批。

## 客户端兼容矩阵与验证边界

2026-12-04 的自动化结果是 Vane 请求协议回归，不是应用商店版本认证。2026-12-06 用户补充了 `fa12521` 本地部署的 iPad 浏览器与 VidHub 基础播放结果；具体应用版本尚未提供，完整用例保持待测，不能用合成 UA 或单次播放替代完整版本兼容结论。

| 客户端 | 302、Range/HEAD、多版本、下载、字幕协议回归 | 真机版本/平台/结果 |
| --- | --- | --- |
| Infuse | 两组合成请求变体；托管版本 302、本地版本回源、下载 302、字幕透传 | 待测 |
| VidHub | 同上 | iPad，2026-12-06 用户报告基础播放/302 通过，本机无明显大流量；应用与 OS 版本、其余用例待补 |
| SenPlayer | 同上 | 待测 |
| Fileball | 同上 | 待测 |
| Emby 官方端 | 同上 | 待测 |
| iPad 浏览器 / Jellyfin Web | [Jellyfin Web 协商回归](jellyfin-web-playback.md) | 2026-12-06 用户报告基础播放/302 通过，本机无明显大流量；浏览器与 OS 版本、其余用例待补 |

独立双方言回归覆盖 Emby/Jellyfin 多 MediaSource、GET/HEAD 下载、大小写参数和层 2 拒绝；主流客户端名称的矩阵用两个明确标注 `fixture-v1/fixture-v2` 的合成请求验证相同路由契约。此处“多版本”指同一影片的多个 MediaSource；合成请求变体不代表客户端软件的发布版本。真机验收需记录实际客户端版本、OS、服务端版本、UA、直链/回源规则、出口网络，并逐项验证播放、拖动续播、两个媒体版本切换、下载、外置字幕和内嵌字幕；遇到 403 保留脱敏状态码与出口条件，不保存直链。实际客户端完成这些用例后才标注该版本兼容。协议测试入口为 `crates/vane-proxy/tests/proxy.rs`。

真机逐项执行与结果记录见 [客户端验收检查表](client-acceptance.md)。
