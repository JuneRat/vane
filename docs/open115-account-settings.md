# 115 全局设置与账号资料

账号访问和凭据刷新由[共享 cloud](cloud-access.md)负责；资料、云下载、播放、整理和入库使用同一账号资源事实。

## 全局 App ID

- 在「连接管理 → 驱动配置」填写 App ID，在「连接管理 → 网盘账号」添加账号。添加账号弹窗也可填写。App ID 是所有账号共用的开放平台应用配置，不能逐账号设置。
- `GET /api/v1/settings/115` 返回 `{app_id: string|null, source: "database"|"unconfigured"}`；`PUT` 接受且只接受 `{app_id: string}`，必须为 1..18446744073709551615 的十进制整数；`DELETE` 清除 App ID，立即停用新授权会话。需要 Admin Bearer，成功响应 `Cache-Control: no-store`。
- 数据库是唯一配置来源；填写并保存 App ID 后启用新的 OpenAPI 授权。启动参数、环境变量和 TOML 不再提供 App ID。未配置也允许启动和登录管理台，创建仅 OpenAPI / 一次扫码双凭据会话返回 `409 app_id_required`，零上游调用。
- 升级时删除 TOML 中的 `open115_app_id`（未知键会拒绝启动），移除旧的 `--open115-app-id` 参数；旧 `VANE_OPEN115_APP_ID` 不再读取，部署示例也不再传入。旧启动值不会自动导入数据库，需管理员在全局设置保存。清除设置保留现有账号凭据。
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

- `GET /api/v1/accounts/{id}/profile` 首次读取或成功快照超过 5 分钟时获取资料；`POST` 手动刷新，但两次尝试至少间隔 60 秒（含失败）。普通账号列表/详情轮询不调用此接口；详情概览挂载、页面刷新或手动刷新时读取。
- 响应 `{user: object|null, updated_at: RFC3339|null, error: string|null}`；用户对象含 `user_id`、`nickname`、`is_vip`、`vip_label`、`vip_expires_at`、`total_bytes`、`used_bytes`、`remaining_bytes`。容量为十进制字符串；时间为 RFC3339/null；未知值保留 null，不当作 0、普通会员或已过期。
- 鉴权沿用实时 Admin Bearer；成功响应 `no-store`。只有白名单字段进入响应，不转发完整上游 JSON、头像 URL、凭据或上游错误原文。
- 请求经 TokenOrchestrator、共享 governor 的 P1/List 配额、同步熔断和单次刷新重放；四个上游读取槽，槽等待超时不发请求；HTTP 有界超时，不持数据库事务等待外部请求。
- 缓存按 `(account_id, token_version)` 隔离、同键并发合并，最多 1024 项，空闲一小时淘汰；停用/待重新授权不调用上游；Token 版本变更不复用旧身份快照。失败保留同键上次成功数据并显示错误与采集时间；重启后重新读取。
- 列表仅显示别名、授权状态/到期、事件开关及分钟请求配额，提供概览、云下载、授权、设置入口，不为每个账号额外读取资料和云下载配额。昵称、UID、会员、容量及云下载配额留在详情概览。头像不在本次范围，沿用当前严格 CSP。

## 115 云下载配额

2026-12-04 核对官方文档，2026-12-05 再次核对并调用真实账号验证：`https://open.115.com/doc/115开放平台/API列表/云下载/获取云下载配额信息.md?raw=true`。`GET https://proapi.115.com/open/offline/get_quota_info` 无查询参数，使用当前账号 OpenAPI Bearer。

2026-12-05 实测：接口返回 HTTP 200、`state: true`、`code: 0`，总额/已用/剩余为 `1500/6/1494`。七个套餐中，六个零额度套餐的 `expire_info` 为 `null`，另一个套餐返回正常到期数组；官方字段表只列出 `object[]`，未描述此空值形态。驱动将 `expire_info: null` 与缺失、空数组统一还原为空明细列表，保留其余套餐及总量；对象、字符串等其他畸形结构仍拒绝。此前将 `null` 直接解码为 `Vec` 会使整份成功响应变成协议错误，页面显示「未知」及通用授权提示，并非 API 路径或该账号授权错误。

- 云下载配额是 115 云下载任务额度，与网盘存储容量、Vane 配置的接口请求限额分别展示；配额接口只读，任务添加和管理见[云下载任务](open115-offline-tasks.md)。
- 账号详情概览提供独立「115 云下载配额」区，展示 `data.count/used/surplus` 的总量、已用、剩余；可展开 `package[]` 的名称、计数和 `expire_info[]` 到期明细。零配额照常显示 0，缺失字段显示未知，不从总量相减推算缺失值；空套餐列表只说明上游未返回套餐明细。
- `GET /api/v1/accounts/{id}/offline-quota` 读取缓存，首次或成功缓存超过 5 分钟时查询；`POST` 手动刷新。成功响应 `{quota: object|null, updated_at: RFC3339|null, error: string|null}`，`quota` 白名单字段为 `count/used/surplus/package`；套餐为 `name/count/used/surplus/expire_info`，到期明细为 `surplus/expires_at`。所有计数均为十进制字符串或 null；上游时间按 Unix 秒解析为 RFC3339，缺失、零或无法表示的到期时间返回 null，不推断为永久有效。
- 单独缓存，不绑定昵称/会员资料刷新；普通账号列表轮询不查询配额。两次尝试至少间隔 60 秒（含失败和手动刷新）；按 `(account_id, token_version)` 隔离、同键并发合并，最多 1024 项、空闲一小时淘汰，最多四个并发上游读取，等槽最多 3 秒。失败保留同键上次成功快照及采集时间，重启后重新读取；重新授权或 Token 版本变化不复用旧版本缓存。
- 沿用实时 Admin Bearer 与 `no-store`、TokenOrchestrator 授权刷新和单次重放、共享 P1/List governor 及同步冷却；上游 429 进入现有同步冷却。不读取 `account_event_sources.cookie_enc`，事件 Cookie 未配置或 `AUTH_REQUIRED` 不阻止读取；账号停用或 OpenAPI 需要重新授权时不访问上游。
- 白名单解码不保留未知上游字段，错误响应使用固定提示；最大 128 个套餐、合计 1024 个到期明细、套餐名最大 256 字节，超限视为协议错误并保留旧快照。负数、分数、溢出计数和畸形结构也视为协议错误，不显示为零。
- 仅增加有界内存缓存，无新表或迁移；不写入 `account_quota_states`，备份无需增加配额内容。

## 验证边界

离线 HTTP 测试覆盖官方字段、大 UID/容量、字符串/数字时间、过期和缺失字段。PG 18 集成测试覆盖未配置扫码拒绝、鉴权、全局设置持久化、清除停用及不回退启动配置、实际扫码 App ID、资料并发合并、失败冷却、禁用账号和 Token 版本隔离。浏览器回归覆盖全局设置草稿、精准大整数保存、未配置引导、卡片展示和失败状态。

云下载配额另有离线 HTTP 测试覆盖 Bearer/无 Cookie/无参数、套餐与到期明细（含实测的 `expire_info: null`）、零/缺失/大整数/畸形响应及错误码映射；缓存单测验证有效期、尝试冷却与失败保留。PG 18 验证权限、并发合并、空到期明细归一化、无事件源和失效 Cookie、Token 版本隔离、停用/重授权状态、授权刷新重放与 429 冷却；浏览器验证列表不读取资料/配额、详情展示、独立刷新、失败保留、零与未知区分及移动/桌面布局。


## 一次扫码与实际身份

账号页默认提供[一次扫码双凭据授权](open115-single-scan-auth.md)，会话捕获全局 App ID，途中修改设置只影响新会话；保留仅 OpenAPI 与独立事件 Cookie 更新入口。成功读取资料时以原 token_version 尝试固定实际 UID，版本变化则不绑定旧结果；已固定 UID 的重新授权必须仍属于同一 115 用户。身份表随整库备份，资料与配额缓存仍是可丢弃的内存数据。
