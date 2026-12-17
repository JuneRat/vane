# 日常策略设置（2026-12-06，P1）

通知、历史保留与[限流及后台容量](resource-admission.md)位于「系统设置」。播放规则、直链改写位于「播放与诊断 → 播放规则」。五组分别保存，管理接口逐请求鉴权并返回 `Cache-Control: no-store`。

「系统设置」提供 [115 App ID](open115-account-settings.md)、通知与运维策略入口。「播放与诊断 → 播放规则」提供播放策略，并说明控制台配置的优先级。通知关闭应在对应设置中保存，不能以清空环境变量代替删除或修改数据库覆盖。

## 配置来源与恢复

每组在 `application_settings` 中存在一行时，数据库值覆盖启动配置；没有该行时，使用当前加载的启动配置，其内部优先级仍为 CLI > 环境变量 > TOML > 默认值。保存关闭的通知、空规则或 0 保留限制也是明确的数据库覆盖。页面区分「数据库配置」与「启动配置（含默认值）」，恢复静态配置须确认并删除该组覆盖。恢复不修改配置文件，随后使用当前已加载的启动值；尚未 SIGHUP 加载的文件改动不会提前生效。

App ID 仍采用原有独立契约：只从数据库读取，清除后停用新授权，不回落启动配置。

## 保存与生效

`GET /api/v1/settings/policies` 返回十进制字符串 `revision`，以及 `notifications`、`playback_rules`、`direct_link_rewrites`、`retention`、`resources` 五组 `{source, version, value}`。`source` 为 `database | startup`，`version` 为该行 UUID 或 null。

容量观测字段 `resource_usage`、`cloud_usage`、`refresh_pending` 和 `organizer_backlog` 分别提供后台份额、网盘发送闸门、未派发刷库键和持久整理积压；精确定义见[资源准入](resource-admission.md#后台份额与等待)。它们只反映采样时状态，不包含账号或请求内容。

`PUT /api/v1/settings/policies/{kind}` 接受 `{expected_version, value}`；`DELETE` 接受 `{expected_version}`。版本字段必须明确传入（未保存为 null）。每次保存替换该组 UUID；不同组之间互不使草稿过期。同组被其他管理员修改时返回 409 `settings_changed`，页面保留草稿并要求重新核对。写入先取得修订行锁，在短事务内检查版本和写库；加密和所有外部 HTTP 调用均在写事务外。

响应 `effect` 包含 `core_applied`、字符串 `core_revision` 和活跃独立 proxy 的 `node_id/applied/last_seen_at`。本机先把同一数据库快照中的路由、策略和修订发布，再确认已生效。保存已提交但发布失败时，返回已保存值并显示等待生效；每 5 秒核对持久化修订，补齐被取消请求留下的发布。失败保留上一有效快照；无效密文或值不会覆盖运行状态，启动遇到无效保存策略则拒绝启动。

独立 proxy 的确认来自下一次条件轮询携带的**已安装 ETag**，首次收到新快照不立即标记已同步。core 将该确认与当前快照比较；重复或非单一合法 ETag 不能作为确认。超过 90 秒未上报的节点沿用既有在线过期规则，不列入活跃节点。没有活跃节点不代表所有离线 proxy 已更新。历史保留按后续调度清理周期执行；状态确认不承诺已经删除全部过期历史。

## 策略值与安全边界

| 组 | `value` | 校验与语义 |
| --- | --- | --- |
| `notifications` | 写入 `{enabled, format, url?, recipient?}`；读取 `{enabled, format, url_configured, recipient_configured}` | URL/收件人省略保留当前值，null 清除，字符串替换；关闭通知可保留接收器。HTTP(S) URL ≤8192 字节，禁止 userinfo、fragment、控制字符；收件人 ≤1024 字节，无控制字符。启用必须有 URL，Telegram 还需 chat_id |
| `playback_rules` | 有序规则数组 | 最多 64 条，每类条件最多 64 项；首条命中、不同条件 AND、同类 OR；空条件匹配全部，未匹配默认直链。身份与权限、实例任务隔离先于分流 |
| `direct_link_rewrites` | `[{from_host, to_base}]` | 最多 32 条，完整源域名不可重复；目标 HTTP(S) 可带前缀，不能含 userinfo、查询或 fragment。原签名路径/查询与 UA 保留，不改变网盘出口限制 |
| `resources` | 受检资源策略对象 | 所有网盘请求速率、播放预留、后台并发与整理积压；字段范围和恢复语义见[资源准入](resource-admission.md) |
| `retention` | `{days, count}` | 天数 0–36500、每任务条数 0–10000000；0 关闭相应限制。沿用终态/删除审批/事件引用保护，仅删除符合条件的运行审计 |

通知整组明文使用主密钥 AEAD 加密为 `sealed:1:<hex>`，AAD 绑定 `vane/application_settings/notifications/{UUID}`。替换 UUID 时重新加密；复制到其他 UUID、篡改或错误主密钥均拒绝。读取、报错、日志与测试回执不返回 URL、收件人或上游原文。输入为密码框，已配置时留空保留，提交后清空。策略随整库备份恢复；清单只保存通知密文，恢复验证会校验通知密文与其他策略，兼容没有设置表的旧备份。

## 整理异常通知

启用运维通知后，对 OPEN115 整理执行按执行 ID 合并提醒。整理失败或待核对、同步无匹配任务或待核对、关联入库请求失败或待核对时发送 `organizer_needs_review`。已关闭处置的执行和离线演练不发送。正常完成、暂时排队和主动跳过只在执行详情显示。已有未处理异常在开启通知后也会参与检查。

出站通知包含执行 ID、固定名称和处理提示，不发送目录、文件名与规则名称。入站定点入库 Webhook 与此渠道独立。每轮领取保留 15 分钟，临时故障在轮内最多发送三次。未获确认或进程中断后，租约到期且异常仍存在才可再次领取。接收端确认后同一执行抑制 24 小时。接收端可能收到重复消息，通知重试不会调用整理或入库接口。

`GET /api/v1/organizer/executions/{id}/sync` 的 `notifications_enabled` 表示本机已启用出站渠道。每页的 `notification` 均覆盖整次执行，包含当前异常标志 `active`、累计领取轮次 `rounds`、最近领取时间 `last_attempt`、最早再次领取时间 `eligible_at` 和最近结果 `outcome`（未领取为空，领取后为 `sending`、`deferred`、`acknowledged`）。确认仅代表接收端回执，不能说明异常已修复。

## 通知测试

控制台仅为 Telegram 和 Bark 显示收件人输入。切换到其他渠道后，保存时忽略未提交的收件人输入。已保存的收件人仍可显式清除。

先保存，再调用 `POST /api/v1/settings/notifications/test`，正文 `{expected_version}`。只使用已保存且本机已应用的配置；版本冲突为 409 `settings_changed`，等待发布为 409 `settings_pending`。进程内最多 1 项并发、两次至少间隔 5 秒，超限为 429。

测试仅发送一次，期限 5 秒，禁止重定向，不重试，也不领取或确认业务告警。复用现有格式与 64 KiB 有界业务回执校验：通用 Webhook 为 HTTP 2xx，其余原生接收器检查成功字段。返回 `{success, code, message, http_status, settings_version, tested_at}`；连接/超时、HTTP 拒绝、业务拒绝分别使用固定安全原因。`success` 表示接收端确认，不承诺最终终端展示；测试关闭通知会返回 `disabled`，不会发送请求。配置随后变化时，该回执仍标识测试使用的版本与时间。

播放格式与网络限制详见 [P1 运维](operations-p1.md#播放分流与网络适配)，历史清理保护详见 [P2 运维](operations-p2.md#同步历史保留)。

## 发布前通知验收

发布前先保存通知配置，再发送一次测试通知。测试请求的 `expected_version` 使用保存返回的 `notifications.version`，回执通过 `settings_version` 标识实际测试版本，配置未应用或版本变化时应拒绝发送。测试请求只发一次，不领取业务告警，也不重试。成功回执只证明接收端确认，不代表终端展示成功。真实 Telegram、Bark 或外部 Webhook 验收需要单独的受控接收器和脱敏记录。

## 播放规则样例试跑

控制台在规则旁列出使用中的条件类型。空条件规则会标明匹配全部请求，位于中间时还会提示后续规则无法生效。展开「模拟播放请求」可试跑当前草稿。

播放编辑器支持对当前未保存的有序规则输入客户端、UA、用户 ID 与来源 IP，展示首条命中和直链/回源动作；无需保存或请求媒体服务器。`POST /api/v1/previews/playback-rules` 复用生产求值器，仍需管理鉴权及会话 CSRF。模拟身份不代表真实授权或实际播放验证，完整请求/结果与边界见 [规则样例试跑](rule-previews.md)。
