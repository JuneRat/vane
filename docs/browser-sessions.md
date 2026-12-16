# 管理台浏览器会话

更新日期：2026-12-08。控制面采用单 core 的可撤销浏览器会话；CLI、Webhook 和独立 proxy 的凭据边界保持各自契约。

## 登录、恢复与退出

NAS 模板启用 `VANE_SETUP_CODE`。GET 会话的成功与未登录响应以 `X-Vane-Login` 提示 setup、password 或 token。前两种模式使用同源 `PUT /api/v1/session`，带浏览器标记和 JSON password，初始化时另带 setup_code。仅允许一个并发密码校验。Argon2id 哈希通过不可覆盖写入保存在数据卷的 admin.phc 中。请保管密码和完整数据卷，重建容器不会重置密码。初始化码仅在哈希文件不存在时有效，不能作为 API Bearer。NAS 模式为进程随机生成内部管理令牌，CLI 不接受浏览器密码。仅在可信网络或 HTTPS 下登录。

旧令牌模式在 `POST /api/v1/session` 时发送实时 Admin Bearer，并带 `X-Vane-Client: browser` 和浏览器的同源 `Origin`。成功后清空令牌输入，服务端设置 `vane_admin_session` Cookie，返回 `{csrf_token, expires_at}`。令牌与会话 ID 不写入 localStorage / sessionStorage；CSRF nonce 仅驻留页面内存，浏览器存储只保留 `vane_theme` 外观偏好。

Cookie 为 host-only、`Path=/api/v1; HttpOnly; SameSite=Strict`；HTTPS 登录另加 `Secure`，不设置持久化 Max-Age / Expires。浏览器的关闭与恢复行为不能代替服务端到期检查。刷新页面先 `GET /api/v1/session`，成功后恢复 nonce 和控制台；401 清除 Cookie 并显示登录页。临时网络/服务错误显示恢复失败与重试入口，避免把暂时不可达当作已注销。

恢复和管理请求携带 `X-Vane-Client: browser`；管理请求另带 nonce。仅这类同源浏览器请求的 401 清理会话 Cookie，失败的 Bearer 登录和无凭据导航不设置清除 Cookie，避免未经授权的失败请求使已有浏览器退登。API 不开放跨来源预检。注销在同一注册表锁内核对绑定 Origin、到期和 nonce 并删除记录；携有效 Cookie 访问另一个 Host/端口也不能被当作已成功退出。

主动退出先确认未保存草稿，再 `DELETE /api/v1/session`。成功撤销服务端记录、清除同路径 Cookie，其他标签页经 BroadcastChannel 同步退登；DELETE 失败保留页面会话并提示重试。缺失或已失效的会话可同源重复退出以清理 Cookie。新登录替换请求原有会话并生成新的 ID / nonce，其他标签页重新恢复。401 会立即中止当前管理请求、轮询和确认弹窗，显示到期、撤销或令牌轮换提示；独立 Webhook 401 不触发管理员退登。

## 服务端有效期与撤销

每个 core 的有界内存注册表最多 256 项，仅保存 256-bit 随机会话 ID 的 BLAKE3 摘要；独立随机 CSRF nonce 使用脱敏秘密类型承载。会话绑定创建时的 Admin Token 摘要及完整登录 Origin（含端口）。绝对有效期 12 小时、空闲有效期 2 小时；成功的会话鉴权更新空闲时间，拒绝请求不续期，活跃请求不能延长绝对期限。截止检查使用单调时钟，`expires_at` 只作为最晚到期的展示时间。这些期限为固定服务策略，无新启动配置或数据库迁移。

注销删除该项；Admin Token 成功轮换时，在配置发布互斥门内撤销所有会话，再发布新配置。登录创建也持有同一门，避免新旧配置间遗留会话。失败的重载和不涉及令牌的重载保留会话。已通过鉴权的在途请求可完成，后续请求必须满足新凭据。服务停机清空注册表，重启后所有旧 Cookie 失效；会话不进入备份，不支持多个控制面进程共享登录。

## 请求鉴权与媒体代理边界

| 请求 | 鉴权 |
| --- | --- |
| `POST /api/v1/session` | 单个正确 Admin Bearer、单个 browser 标记、合法同源 Origin |
| `GET /api/v1/session` | 有效 Cookie；返回 nonce 与到期时间 |
| `DELETE /api/v1/session` | 同源 Origin；有效 Cookie 另须匹配 CSRF nonce |
| 其他管理 `/api/v1/`（含日志与播放诊断） | Admin Bearer 或 Cookie；Cookie 写请求须 Origin + `X-Vane-CSRF` |
| `/metrics` | 原有实时 Admin Bearer 或显式免鉴权配置，Cookie 不授予访问 |
| `/api/v1/library/requests` 及其查询/取消 | 任务专用受限 Bearer；Cookie 不授予访问 |
| `/api/v1/sync/trigger-path` | 已退役，固定返回 410 迁移提示，不执行工作 |
| `/internal/v1/proxy/*` | 独立 Sidecar Bearer，Cookie 不授予访问 |

显式 Authorization 优先：错误、重复或畸形 Bearer 不回落到 Cookie。重复/畸形管理 Cookie、不同 Host/端口、写请求缺失/重复/错误 Origin 或 CSRF 均拒绝。带 Origin 的读请求同样核对绑定来源。管理数据、会话成功及失败响应均 `Cache-Control: no-store`。

Cookie 不按 TCP 端口隔离，且 Emby 的 `/api/v1/` 路径也可能收到同主机 Cookie。`vane-proxy` 在缓冲、流式、WebSocket 请求及普通查询运输层统一剔除管理 Cookie 和 `X-Vane-CSRF` / `X-Vane-Client`，保留其他 Cookie 对及多值头；上游普通响应、PlaybackInfo 和 101 响应的同名 Set-Cookie 均过滤，防止媒体服务器接收或覆盖管理凭据。

前置 TLS 反代须保留浏览器访问的 Host（含非默认端口），例如 Nginx 的 `proxy_set_header Host $http_host;`。会话校验不读取 X-Forwarded-Host，不依赖未经验证的转发头推测来源。管理页面与 API 需共用 Origin。HTTP 内网部署仍可登录；公网管理入口应按现有部署边界配置 TLS 和访问控制。

## 验证

离线单元测试覆盖精确绝对/空闲到期、拒绝请求不续期、容量回收、替换/注销/轮换、随机性与脱敏、重复凭据及 Origin / CSRF。代理 HTTP 与 TLS WebSocket 测试验证真实运输层剔除，普通媒体 Cookie 和响应头仍保留。

`pg_admin::session_cases` 是使用隔离 PostgreSQL 的 ignored 集成测试，覆盖实际管理/日志接口、CSRF 写入保护、CLI 与独立凭据边界、Cookie 重放拒绝、重载轮换及 core 重启。浏览器回归覆盖刷新恢复、Cookie 属性及 JS 不可见、注销/刷新、跨标签页撤销、过期、恢复/注销失败重试和草稿确认。执行方式遵循 [前端验证](../web/README.md#验证) 和根目录 [AGENTS.md](../AGENTS.md)。

2026-12-06 本批验证：fmt、全 Workspace Clippy（`-D warnings`）通过；默认 Rust 399 通过、212 按约定忽略，完整 PG 管理回归 89 通过，最终会话安全边界修订后另复验 3 项会话 PG 用例。前端 typecheck/lint/build 和最终完整 93 项浏览器回归通过。无新迁移；本批未执行候选镜像恢复演练或播放器真机验收。
