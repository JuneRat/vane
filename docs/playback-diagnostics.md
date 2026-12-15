# 播放失败诊断

「连接管理 → 媒体与播放 → 播放诊断」（`#/media/diagnostics`）集中展示 Vane 近期记录的 HTTP 4xx/5xx 播放请求，复用 [Web 日志面板](operations-p2.md#web-日志面板) 的内存缓存。它是管理员排障入口，不包含媒体播放控件，不新增数据库表、监听端口或网盘请求。

## 首页首次扫描与刷库

首次入库向导在账号有效、服务器已绑定且尚无入库记录时提供目录扫描。选用根目录只会填入 `/`，点击「扫描所选目录」才会提交。请求受理后打开该媒体库的请求详情。已有运行时可直接查看进度。

试播卡片只读取当前引导媒体库的第一页刷新状态，按服务器 ID 对应结果。等待重试时显示最早尝试时间，受阻时显示具体原因。请求已受理仍需到媒体库确认影片是否出现。结果未知时请先核对媒体库，首页不会重发刷新请求。其他绑定请打开「查看刷新状态」翻页。

首页最近一次播放失败来自全局缓存，可能与试播卡片中的媒体库无关。点击「查看同类失败」按阶段、状态码及已知的入口、服务器和任务筛选。没有识别出服务器时，先核对解析来源和 Host。

## 从最近入库追踪影片

首页「最近入库」通过管理员接口 `GET /api/v1/media-files/recent` 按登记 ID（UUIDv7）降序读取最多 6 个未退役媒体库中的活跃视频，显示首次登记时间和本地相对路径。再次扫描不会把旧记录排到最前。首页同时显示近一小时缓存中的播放失败请求总数，覆盖所有媒体库。

点击影片进入「活动记录 → 托管文件」。`GET /api/v1/media-files/{id}` 返回本地检查结果和 `observation`。按文件版本、所属任务与最后观察到该文件的运行序号关联扫描。只有这次扫描确由整理交接触发时才提供对应的 `execution_id`。后续扫描可能改变关联，运行历史清理或版本变化时可能无法关联。不能据此推断单个文件的完整归档历史。

文件详情分别显示 STRM 指纹检查和各实例的[媒体库刷新](media-integration.md)状态。刷新受理仅表示该媒体库的请求已被接受。点击「自检这部影片」带入媒体库、服务器和文件 ID，用户点击运行后才发起探测。指定影片不在最近 30 个样本中时单独读取并核对归属，失效或跨库时停止。失败或待确认的环节提供相应配置和排查入口。302 之后的播放仍需客户端验证。

## 使用与观测边界

页面将统计范围说明默认折叠，筛选区紧凑排列，桌面首屏显示近期失败请求。阶段汇总按钮标识当前选中的阶段。

- 支持最近 15 分钟、1 小时、24 小时窗口，以及节点、媒体服务器、同步任务、请求入口、失败阶段和 HTTP 状态筛选。页面每页 50 条，翻到较早页时暂停周期刷新；刷新失败保留同一查询的结果并提示可能过期。Admin Token 失效后退出会话并清空页面。
- 四项汇总为当前时间窗口和筛选条件下**仍在缓存中的失败请求数及涉及的不同节点、实例、任务数**，不受当前分页游标影响。未知实例或任务不计入对应实体数。它们不是完整历史计数、实际播放人数或播放失败率；重复 Range 请求分别计数。
- 本机保留最近 2,000 条日志（含服务与播放日志），每个独立 proxy 上报最近 200 条替换快照，core 最多缓存 64 个远端节点。90 秒无上报显示「上报超时」，1 小时淘汰；缓存满额淘汰，重启清空，采集受日志级别控制。24 小时筛选不会扩充保留容量，空缓存不能证明播放正常。
- `client` 是客户端播放入口；`internal` 是媒体服务器内部取链，也可能来自预热、探测或转码，不直接等于用户播放。
- `elapsed_ms` 只计到响应头就绪，不读取视频正文。Vane 成功发出 302 后，客户端直接访问 CDN；后续 CDN 拒绝、缓冲、解码等问题无法从此面板确认，应结合客户端日志。成功 2xx/3xx 不出现在失败列表中。
- 按日志事件 UUID v7 降序显示。时间窗口使用事件的 RFC3339 时间戳，排除窗口外和未来时间的记录；远端节点应同步时钟。翻页查询重新读取当前缓存及窗口，淘汰或窗口移动后可能返回空页，不承诺历史快照一致性。

## 原因归类与排障入口

阶段基于已审核的固定 `reason`，不解析任意错误正文或猜测 Cookie、Token、网络故障。HTTP 429 优先归为限流与配额；其他状态依据下表归类，缺少原因或未纳入分类的原因保持 `unknown`。

| stage | 页面名称 | 已知 reason |
| --- | --- | --- |
| `authorization` | 身份与权限 | `missing_token`、`invalid_token`、`authorization_lookup`、`policy_user_lookup` |
| `routing` | 实例路由 | `unknown_server` |
| `scope` | 任务与来源范围 | `resolver_scope`、`empty_scope`、`task_scope` |
| `mapping` | 文件映射 | `invalid_path`、`file_not_found`、`ambiguous_file` |
| `quota` | 限流与配额 | 所有 HTTP 429；`link_rate_limited` |
| `upstream` | 上游请求 | `resolver_upstream`、`internal_resolve`、`unmanaged_source`、`streaming_manifest`、`progressive_transcode`、`head_passthrough`、`playback_policy` |
| `response` | 直链响应 | `invalid_redirect`、`invalid_rewrite` |
| `unknown` | 未分类 | 无原因，或未分类的已审核原因 |

`resolver_scope` 且实例/任务为 unknown，表示内部 `/p/` 请求未能匹配媒体实例的来源范围，通常还未调用网盘 resolver。当前原型默认 `strict`：只配置任务绑定不足以开放内部取链，还须配置 `resolver_host` 或 `resolver_allow_cidrs`。Host 匹配时若另配置 CIDR，来源必须同时匹配；没有 Host 匹配时，只接受恰好一个实例的来源 CIDR 匹配，重叠范围拒绝。应从实际媒体服务器容器核对来源，使用明确的单机范围；Docker 容器地址变化后须重新核对配置。2026-12-11 本地 Jellyfin 的实测修复见[来源配置记录](validation/local-image-switch-2026-12-11.md#后续-jellyfin-内部解析来源修复)。

每条请求提供固定中文原因说明和阶段建议，并关联以下入口：

- **查看相关日志**：预选 `kind=playback` 与节点，以任务 ID、实例 ID、原因或状态作为关键词，展示同一范围的日志，而非保证定位到唯一请求。
- **进入部署自检**：仅在任务及实例均可解析时提供，带入 `task_id` 和 `media_server_id`。自检页先读取现有绑定，关联实例未绑定时留空并提示；任务已删除或不可见时保留未解析状态，不自动改选其他任务。导航不会执行自检。
- **文件检查与修复**：仅在任务可解析时提供，打开该任务的托管文件列表；用户仍需选择文件和执行已有检查或修复操作。
- **媒体服务器设置**：仅在实例可解析时提供，打开对应实例。

任务和实例名称从现有 Admin API 读取，首次进入和手动全局刷新时更新，不额外访问网盘补齐身份。未知或已删除实体显示 UUID；元数据读取失败时提示并停用对应入口。自检与修复沿用原操作的权限、绑定校验和确认流程。

## Admin API 契约

`GET /api/v1/playback-failures` 使用实时 Admin Bearer，所有响应（含 400/401）设置 `Cache-Control: no-store`。与 `/api/v1/logs` 共用授权中间件，Sidecar Token 不可替代 Admin Token；令牌轮换立即生效。

所有筛选项为 AND 关系，未知或非法参数返回固定 400 错误 `bad_request` / `invalid log filters`，不回显输入。

| 查询参数 | 契约 |
| --- | --- |
| `node_id` | 合法 Vane NodeId，精确匹配 |
| `server_id`、`task_id` | UUID，精确匹配 |
| `stage` | 上表中的阶段枚举 |
| `listener` | `client` 或 `internal` |
| `status` | 400–599 的整数 |
| `minutes` | 1–1440 的整数，默认 60 |
| `before` | UUID 排他游标，记录 ID 小于该值 |
| `limit` | 1–200 的整数，默认 50 |

响应字段：

| 字段 | 内容 |
| --- | --- |
| `items` | 失败请求数组，字段为 `id`、`node_id`、`at`、`status`、`stage`，以及可空的 `reason`、`action`、`listener`、`kind`、`method`、`server_id`、`task_id`、`elapsed_ms` |
| `summary` | `failures`、`affected_nodes`、`affected_servers`、`affected_tasks`、`by_stage`、`by_status`、可空 `latest_at` |
| `next_before` | 存在更多当前缓存记录时为最后一项 UUID，否则为 null |
| `sources` | 已知缓存来源；含 `node_id`、`local`、`stale`、`capacity`、可空 `last_report_at`，不因记录筛选而缩减 |
| `scope` | 固定 `recent_memory` |
| `as_of`、`window_start` | 本次查询的 RFC3339 时间及窗口下界 |

`by_stage` / `by_status` 只包含有匹配记录的项，状态码为 JSON 对象键；各计数受缓存容量约束，使用 JSON 整数。实例及任务只返回合法 UUID，日志中的 `unknown` 转为 null。`elapsed_ms` 只接受有限非负数。

API 仅从已验证的 `playback_access` 记录生成视图，不返回原始日志载荷、URL、路径、文件名、IP、UA、Host、Token、Cookie、请求/响应头、签名 Location 或任意错误正文。远端快照继续使用现有二次校验、容量和 TTL 限制；本机与远端锁顺序读取，排序和汇总在释放锁后执行。

## 验证范围

Rust 离线回归覆盖失败记录与时间窗口筛选、固定原因分类、精确实体筛选、分页独立汇总、远端替换与过期、缓存容量、实时 Admin 鉴权、无缓存响应和非反射式参数错误。浏览器 Mock 回归覆盖筛选、分页、暂停刷新、读取失败保留、401 清除、未知实体、文本转义、准确预选绑定及导航不触发写操作，并检查 390px/1440px 浅深色布局。

本轮不新增迁移，不需要真实数据库补充用例；浏览器 Mock 不作为播放器真机、115 CDN 或跨出口网络验收。全工作区与本地容器验证结果同步记录于 [P2 验证记录](operations-p2.md#验证记录)。
