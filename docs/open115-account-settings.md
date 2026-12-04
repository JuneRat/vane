# 115 全局设置与账号资料

## 全局 App ID

- Web 导航「核心配置 → 全局设置」，账号列表和扫码弹窗同时提供入口。App ID 是所有账号共用的开放平台应用配置，不能逐账号设置。
- `GET /api/v1/settings/115` 返回 `{app_id: string|null, startup_app_id: string|null, source: "database"|"startup"|"unconfigured"}`；`PUT` 接受且只接受 `{app_id: string}`，必须为 1..18446744073709551615 的十进制整数；`DELETE` 删除面板覆盖值并恢复启动默认值。需要 Admin Bearer，成功响应 `Cache-Control: no-store`。
- 优先级：数据库覆盖值 > 启动默认值；启动默认值内部仍为 CLI > env > TOML。未配置也允许启动和登录管理台，创建扫码会话返回 `409 app_id_required`，零上游调用。
- 数据库 `application_settings`（0015）是面板值的唯一事实源；保存不修改环境/TOML，不需重启。设置本身不含 AppSecret、访问 Token 或 Cookie。
- 新二维码读取保存后的 App ID，已开始的会话沿用其原应用，现有 Token 不变；切换已有账号所属应用应重新扫码授权。更改 App ID 不等同于延长 115 应用权限或账号会员有效期。
- App ID 应来自已获批的 115 开放平台应用；界面所有输入、API JSON 和展示均用字符串，避免 JS 大整数精度损失。

## 账号卡片与资料接口

2026-12-04 核对官方文档：`https://open.115.com/doc/115开放平台/API列表/用户管理/用户信息.md?raw=true`。`GET https://proapi.115.com/open/user/info` 以当前账号 OpenAPI Bearer 读取用户资料，无用户 ID 请求参数。

| 上游字段 | 卡片显示 |
| --- | --- |
| `user_id` | 115 UID（字符串） |
| `user_name` | 115 昵称，与用户自定义的账号别名分开 |
| `vip_info.level_name` | 原样显示会员名称，不从到期时间推断等级 |
| `vip_info.expire` | 会员到期时间；0 表示无有效会员，缺失/无效表示未知 |
| `rt_space_info.all_total.size` | 总空间 |
| `rt_space_info.all_use.size` | 已用空间 |
| `rt_space_info.all_remain.size` | 剩余空间 |

- `GET /api/v1/accounts/{id}/profile` 首次读取或成功快照超过 5 分钟时获取资料；`POST` 手动刷新，但两次尝试至少间隔 60 秒（含失败）。普通账号列表/详情轮询不调用此接口；卡片挂载、页面刷新或手动刷新时读取。
- 响应 `{user: object|null, updated_at: RFC3339|null, error: string|null}`；用户对象含 `user_id`、`nickname`、`is_vip`、`vip_label`、`vip_expires_at`、`total_bytes`、`used_bytes`、`remaining_bytes`。容量为十进制字符串；时间为 RFC3339/null；未知值保留 null，不当作 0、普通会员或已过期。
- 鉴权沿用实时 Admin Bearer；成功响应 `no-store`。只有白名单字段进入响应，不转发完整上游 JSON、头像 URL、凭据或上游错误原文。
- 请求经 TokenOrchestrator、共享 governor 的 P1/List 配额、同步熔断和单次刷新重放；四个上游读取槽，槽等待超时不发请求；HTTP 有界超时，不持数据库事务等待外部请求。
- 缓存按 `(account_id, token_version)` 隔离、同键并发合并，最多 1024 项，空闲一小时淘汰；停用/待重新授权不调用上游；Token 版本变更不复用旧身份快照。失败保留同键上次成功数据并显示错误与采集时间；重启后重新读取。
- 列表以卡片显示别名、昵称、UID、会员、容量及原有授权/事件/配额状态，详情概览也展示资料；保留管理、重新授权、限流编辑等原入口。头像不在本次范围，沿用当前严格 CSP。

## 验证边界

离线 HTTP 测试覆盖官方字段、大 UID/容量、字符串/数字时间、过期和缺失字段。PG 18 集成测试覆盖未配置扫码拒绝、鉴权、全局设置持久化与优先级、实际扫码 App ID、资料并发合并、失败冷却、禁用账号和 Token 版本隔离。浏览器回归覆盖全局设置草稿、精准大整数保存、未配置引导、卡片展示和失败状态。
