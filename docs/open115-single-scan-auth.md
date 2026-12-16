# 115 一次扫码双凭据方案（2026-12-04）

状态：已实现一次手机扫码的服务端编排和 Web 入口，并通过离线 HTTP、隔离 PostgreSQL 18 与浏览器回归验证。**当前 `alipaymini` Cookie 与实际配置 App ID 的组合尚未完成真实手机扫码验收**；不能把 Mock 通过视为上游协议实测。本轮不改变已有封板标签。保留“仅 OpenAPI 授权”和独立事件 Cookie 扫码入口。

## 1. 目标与职责分工

用户只扫描一次 **Cookie 登录二维码**，后台取得 Cookie 后，再用该登录会话确认当前配置 App ID 的 OpenAPI 授权。两份凭据分别保存、分别管理有效性：

- **OpenAPI 承担日常主链路**：目录扫描、增量同步、文件事实复核、下载/播放取链，以及通过 OpenAPI 提供的账号资料读取。Access Token 到期后通过 Refresh Token 轮换，不依赖 Cookie。
- **Cookie 补充事件能力**：读取操作记录、查询事件对象的当前位置，并在本次授权流程中代用户确认 OpenAPI 设备码。事件提示引发的目录复核仍使用 OpenAPI。
- 不因持有 Cookie 就默认启用上传、远端改名/移动/删除、分享转存或离线下载；本方案不新增这些产品能力，也不把日常取链自动切换到 Cookie 接口。

已实现的昵称、会员与容量资料从 `/open/user/info` 读取，见[全局设置与账号资料](<open115-account-settings.md>)。因此，**不能将 Cookie 过期描述为这些资料必然停止更新**；只有明确依赖 Cookie 的额外资料接口才受该 Cookie 状态影响。资料与云下载配额的缓存、验证状态以其自身文档为准。

## 2. 一次手机扫码的协议顺序

```text
用户扫描并确认 Cookie 登录二维码
        ↓
后台取得完整 Cookie（现有事件登录保留 UID/CID/SEID/KID）
        ↓
为当前配置的有效 App ID 申请 OpenAPI 设备码，并保留本次 PKCE 参数
        ↓
后台使用 Cookie 对该 OpenAPI 设备码执行“扫码”和“确认扫码”
        ↓
使用已确认的设备码及本次 PKCE verifier 兑换 Access Token / Refresh Token
        ↓
核对 Cookie 与 OpenAPI 的实际 115 UID 一致
        ↓
分别加密保存凭据，日常运行按职责使用
```

公开实现依据为 `p115client` 的 `login_with_open(app_id)` / `login_another_open(app_id)`：先申请 OpenAPI 设备码，再使用已有 Cookie 调用 `login_qrcode_scan` 和 `login_qrcode_scan_confirm`，最后兑换 Token。用户只操作一次手机扫码，后台实际完成的是两套授权流程。

| 步骤 | 接口或现有入口 | 凭据关系 |
| --- | --- | --- |
| Cookie 登录 | Vane 现有 `EventClient::qr_start` / `qr_poll` / `qr_finish`；当前兑换 `alipaymini` 会话 | 取得 Cookie，不等于已取得 OpenAPI Token |
| 申请 OpenAPI 设备码 | `POST passportapi.115.com/open/authDeviceCode` | 提交有效 `client_id` 与本次 PKCE challenge |
| 后台扫码 | `GET qrcodeapi.115.com/api/2.0/prompt.php` | 使用 Cookie，指定本次 OpenAPI 设备码的 `uid` |
| 后台确认 | `GET qrcodeapi.115.com/api/2.0/slogin.php` | 使用同一 Cookie 与同一 OpenAPI 设备码 |
| 兑换 OpenAPI Token | `POST passportapi.115.com/open/deviceCodeToToken` | 使用已确认的 `uid` 与匹配的 `code_verifier` |
| 后续刷新 | `POST passportapi.115.com/open/refreshToken` | 只使用 Refresh Token，不使用 Cookie |

**不能把现有 OpenAPI 二维码直接视为 Cookie 登录二维码**，也没有证据表明仅凭 OpenAPI Token 就能反向取得 Cookie。两种流程的设备码不能未经验证直接混用。Cookie 自动确认仍要求 App ID 有效，不绕过应用审核、停用、到期或开发者资质限制。

## 3. Cookie 失效与 OpenAPI 的独立性

**Cookie 正常过期或该登录会话失效，通常不会使已经签发的 OpenAPI Token 随之失效。** OpenAPI 在完成授权后依靠自身的 Access Token / Refresh Token 运行；刷新请求不需要原始 Cookie。

以下以“Cookie 失效，但 OpenAPI 授权、账号状态、网络和配额均正常”为前提：

| 功能 | 预期行为 |
| --- | --- |
| 已入库媒体播放取链 | 继续使用 OpenAPI |
| 手动目录扫描、已启用的定时增量同步 | 继续使用 OpenAPI |
| 读取 OpenAPI 账号资料 | 继续，遵循资料接口自身的缓存与错误处理 |
| Access Token 自动刷新 | Refresh Token 有效时继续 |
| 采集新的操作事件、查询事件对象当前位置 | 暂停，提示更新 Cookie |
| 通过事件及时发现新增、移动或改名 | 受影响；不能承诺新文件仍能及时自动入库 |
| 使用该 Cookie 自动确认新的 OpenAPI 授权 | 不可用，需重新扫码取得有效 Cookie |

现有 Vane 对 Cookie 鉴权失败的处理是将 `account_event_sources` 标记为 `AUTH_REQUIRED` 并停用事件源，**不因此覆盖 `accounts` 的 OAuth 凭据或将整个账号标记为 `REAUTH_REQUIRED`**。事件授权更新与 Token 轮换使用各自的凭据与版本守卫。依据：[事件授权契约](<reference/architecture-baseline.md#79-事件授权与队列管理封板后补充2026-12-03>)、[事件源存储](<reference/database-baseline.md#7-事件同步与手动扫描范围迁移-0009>)、[事件失败处理](<../crates/vane-db/src/repos/events.rs>)。

该独立性不代表 OpenAPI 永久有效：Refresh Token 自身过期、授权撤销、应用失效或账号级限制仍可能中断 OpenAPI。Cookie 也不是 Refresh Token 的替代品。即使 Cookie 仍有效，OpenAPI 重新授权也应属于明确的授权操作，不在每次播放或后台轮询时反复触发。

## 4. 实现遵守的边界

1. 复用现有 Cookie 登录与 PKCE 实现，补齐 Cookie 确认 OpenAPI 设备码的驱动能力及服务端编排；不把第三方客户端作为运行时依赖。会话记录创建时所用 App ID，避免中途配置变更导致设备码与应用错配。
2. Cookie 与 OpenAPI 必须属于同一个实际 115 UID；更新已有账号时也要核对目标身份，不根据用户填写的账号名称判断。外部 UID 等标识继续按字符串处理。
3. Cookie 与 OAuth 凭据继续使用各自的加密信封、行级 AAD 与版本/并发守卫；Cookie、Token、PKCE verifier、扫码票据不写日志、不返回前端、不放浏览器存储。前端仅接收受保护的二维码内容和脱敏进度/结果。
4. 保留“仅 OpenAPI 授权”和独立更新事件 Cookie 的路径。Cookie 更新失败不得清空仍有效的 OpenAPI 凭据；OpenAPI 授权失败不得将新账号报告为可正常使用。Cookie 已取得但 OpenAPI 未完成时，应明确显示部分完成及重试入口，不能展示整体成功。
5. 新建账号仍须在取得有效 OpenAPI Token 后创建正式账号行，遵守现有账号不变量；中间 Cookie 暂存在有界内存会话，取消、超时和清理策略见下一节；不为保存半成品绕过账号构造与数据库约束。重新授权失败时不主动清空现有凭据，但不承诺上游的新授权操作不会影响其授权名额或旧授权。
6. HTTP 调用全部在数据库事务外执行。沿用现有有界超时、禁止重定向、载荷上限与脱敏错误处理，授权后台任务应有容量上限、截止时间和取消机制，不无限重试登录。
7. Cookie 失效只降级依赖 Cookie 的能力；已有增量计划按原配置执行，不新增自动全量或恢复后自动全量。离线事件缺口与受限目录核对继续遵守现有[事件协议边界](<open115-events.md>)。

## 5. 已落地的会话、接口与落库契约

账号页默认选择“一次扫码：OpenAPI + 事件同步”。管理员提供账号别名；重新授权另传目标账号 UUID。App ID 仅来自全局设置，未填写或清除后停用新会话。会话开始时捕获已保存的 App ID，途中修改设置仅影响下一次会话。浏览器仅显示 Cookie 登录二维码，不显示后台 OpenAPI 二维码；凭据、PKCE 与原始扫码票据不返回浏览器，也不写浏览器存储。两份凭据验证完毕且事务提交成功后才显示整体成功。

| Admin API | 请求与用途 |
| --- | --- |
| `POST /api/v1/accounts/115/combined-auth` | `{account_name, target_account_id?: UUID}`，创建后台会话；未配置 App ID 返回 `409 app_id_required` |
| `GET /api/v1/accounts/115/combined-auth/{session}` | 只读进度；不通过轮询重复兑换凭据 |
| `POST /api/v1/accounts/115/combined-auth/{session}/retry` | 重试部分完成的会话；不重新登录 Cookie |
| `DELETE /api/v1/accounts/115/combined-auth/{session}` | 取消保存前的会话并清理临时凭据；已进入 `saving` 返回 409，等待确定的提交结果 |

均要求现有 Admin Bearer；成功响应为 `Cache-Control: no-store`。返回 `session_id`、字符串 `app_id`、`state`、可空 `qrcode_content`、RFC3339 `expires_at`、`cookie_ready`、`openapi_ready`、`can_retry`、脱敏 `error`、可空 `error_code` 和可空 `account_id`。状态为 `starting → pending/scanned → authorizing → verifying → saving → authorized`；异常可进入 `partial / failed / cancelled / expired`。过期或不存在的会话读取返回 404。`cookie_ready`/`openapi_ready` 是本次流程进度，不能替代数据库中账号的实时健康状态。

- 每进程最多 32 个会话；同一目标账号或同名新账号最多一个进行中会话，冲突 409，容量满 429。容量在网络调用前预留。整体期限 10 分钟，首次准备和扫码最多 4 分钟，后台约每 2 秒轮询一次；授权 HTTP 有超时、不跟随重定向、响应最多 2 MiB。
- Cookie 已取得、OpenAPI 未完成时进入 `partial`，不会创建半成品账号。每会话最多 3 次尝试（含首次），只由管理员点击重试。已换得 Token 时复用该 Token 继续身份验证；两份凭据均已验证时，重试只做持久化、零 HTTP。App ID 无效/未获批/停用/到期或开发者资质失效时，设备码申请、Cookie 确认或 Token 兑换阶段统一返回明确提示和 `error_code: "app_id_invalid"`，`can_retry: false`；一次扫码弹窗自动展开 App ID 编辑框，保存后由管理员点击「重新生成二维码」。Cookie 确认接口的 2xx/4xx JSON 应用错误也保留该分类，不误报 Cookie 失效。修改全局设置后必须重新生成会话，旧会话不会换应用或继续重试。
- 取消、超时、终止失败、完成或服务关闭会清理临时秘密。重启不恢复未完成授权。保存阶段不接受取消，也不在原期限到达时丢弃提交结果；成功结果至少保留 60 秒供轮询读取。数据库写入设置事务内 5 秒锁等待和单语句 15 秒上限；无法确认提交时保留同一会话标识供幂等重试。
- 迁移 `0016_account_115_identities.sql` 保存经验证的实际 UID；别名不是身份凭据。旧账号首次串联前先用原 OAuth 探测并以 `token_version` 固定 UID；已绑定身份的账号可在旧 OAuth 失效时重新扫码。未绑定且无法验证原 OAuth 的旧账号须先恢复“仅 OpenAPI 授权”。资料成功读取和独立事件 Cookie 校验也可固定旧账号 UID；并发版本变化时拒绝旧结果。已有 UID 不允许用新扫码身份覆盖。
- 新账号的 `accounts`、配额状态、UID、事件源在同一短事务创建。更新账号在网络请求完成后依次取得 `AccountEvents → AccountTokenRefresh` 会话锁，按捕获的 `token_version` 与事件 `generation` 检查再提交；任何一项已变化就拒绝覆盖。OAuth 和 Cookie 继续分别使用 `RowAad::Account` 与 `RowAad::EventCookie`。Cookie 更新沿用事件源既有快照/缺口语义。
- `last_auth_session_id` 处理提交回执丢失；重复保存同一已成功会话不重复递增凭据版本。已固定 UID 的账号走旧“仅 OpenAPI”入口同样验证 UID 和版本，同时保留事件 Cookie。独立 Cookie 更新也验证 UID、OAuth 版本与事件 generation。
- 整库备份自动包含身份表；迁移 0016 存在时清单另核对身份记录数，旧备份无需存在该字段。临时授权会话不备份。


## 6. 验证状态与后续验收

| 项目 | 当前证据 / 后续要求 |
| --- | --- |
| Vane 独立取得 Cookie、读取事件 | 已有真实账号协议记录，见[事件协议验证](<open115-events.md>)；不据此推定全部 Cookie 接口均可用 |
| Vane 独立完成 OpenAPI PKCE 与刷新 | 已有实现及协议记录，见[架构 §5.1](<reference/architecture-baseline.md#51-115-openapi-适配器与-token-原子轮换>) |
| Cookie 自动确认 OpenAPI 设备码 | 已核对第三方公开实现；Vane 当前 `alipaymini` Cookie 与配置 App ID 的组合尚待真实验证 |
| 一次扫码完整串联 | 已实现；离线测试核对 Cookie/OpenAPI 两套设备码、PKCE 配对、捕获 App ID、大 UID、独立加密及原子落库；真实手机操作仍待验收 |
| Cookie 失效不妨碍 OpenAPI | PG + HTTP Mock 验证事件鉴权失败停用事件源、不改 OAuth；后续身份读取、目录列举、取链与 Refresh Token 刷新均可用且不携带 Cookie |
| 异常、并发与恢复 | 已覆盖账号不匹配、App ID 失败、部分完成、取消/过期、重复轮询、配置变更、凭据并发更新、持久化回滚/重试、容量与尝试上限；前端覆盖进度、重试、迟到响应、保存期间禁用取消与两种授权方式切换 |

2026-12-04 再次核对 `p115client/client.py`，SHA-256：`020e79b3ec30552795b23b6778a117cd88c0ba095fb1366d95904ed0ab5343e5`。明确 `prompt.php` 只带 `uid`；`slogin.php` 带同值 `key/uid` 及 `client=0`，两者使用 Cookie。该证据来自公开源码，未用真实账号执行新的登录或失效实验。

真机验收应使用指定 App ID 与允许重新授权的 115 账号：记录一次手机扫码是否完成、后台两个确认接口的脱敏状态、保存后两条独立能力是否正常。不要记录 Token/Cookie/扫码票据；新 OAuth 授权可能影响上游旧授权名额，不能用离线测试承诺其不受影响。实测结论先回写本文。

本地验收：`cargo fmt --all -- --check`、工作区 Clippy `-D warnings`、完整离线单测；隔离 PG 18 的全工作区 ignored 回归（单线程执行，排除需要候选镜像的两项 Docker 演练）及新增授权专项；Web typecheck/lint/build、48 项 Playwright 回归；21 项部署脚本单测，以及真实 PG 快照/恢复清单核对。手机扫码未实测，本轮未替换运行中的镜像。

## 7. 参考

- [p115client 源码](https://github.com/ChenyangGao/p115client/blob/main/p115client/client.py)：`login_with_open`、`login_another_open`、`login_qrcode_scan`、`login_qrcode_scan_confirm`。
- [p115client 开放应用授权示例](https://p115client.readthedocs.io/en/latest/example/01.%E6%8E%88%E6%9D%83%E7%99%BB%E5%BD%95open%E5%BA%94%E7%94%A8.html)：已有 Cookie 客户端授权指定有效 App ID。
- [Vane OpenAPI 授权与刷新](<../crates/vane-drivers/src/open115/auth.rs>)。
- [Vane Cookie 登录与事件客户端](<../crates/vane-drivers/src/open115/events.rs>)。
- [Vane Token 编排](<../crates/vane-server/src/token.rs>)。

外部默认分支与文档会变化；第三方实现仅作协议参考，不视为 115 的长期接口保证。
