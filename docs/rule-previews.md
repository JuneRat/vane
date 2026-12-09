# 规则样例试跑（2026-12-06）

任务新建/设置页的高级设置提供「试跑同步过滤」，全局设置的播放规则编辑器提供「试跑播放规则」。两者都使用当前未保存的规则与手动样例，无需先创建或保存任务。样例只保存在页面内存，不存入浏览器存储。修改规则或样例立即清除结果和错误，并取消未完成请求；旧响应不能覆盖新草稿。样例输入框内回车不会触发外层保存表单。

## 范围

这是单条样例的本地规则求值，不是远端 Dry-Run。接口不查数据库、不列举网盘、不取链、不验证真实媒体身份/权限、不触发同步/刷库/预热；不修改任务、策略、文件、水印、缺失计数或运行审计。请求沿用管理 Bearer 或浏览器会话鉴权，浏览器 POST 必须通过同源/CSRF 校验，响应 `Cache-Control: no-store`。

“纳入”仅表示通过分类与同步过滤。实际入库还受权限、任务状态、文件名/路径、所有权与冲突、元数据下载大小上限等约束。播放结果仅为策略动作，真实播放仍须先通过 Token、条目权限和任务隔离；非托管路径、转码、CDN 出口和实际解码不由此保证。样例无需 Token、Cookie 或直链。

## 同步过滤接口

`POST /api/v1/previews/sync-filter`，JSON 请求体最多 64 KiB：

```json
{
  "sync_options": {"exclude_dirs":["Extras"],"exclude_files":["sample*"],"min_video_bytes":10485760,"download_nfo":true,"download_subtitles":true,"download_images":true},
  "sample": {"kind":"file","directory":"Movie/Extras","name":"sample.mkv","size_bytes":"9007199254740993"}
}
```

目录样例使用 `{"kind":"directory","path":"Movie/Extras"}`。目录相对任务根，空串表示根；最多 4096 UTF-8 字节、64 层，每段最多 255 字节，不接受绝对路径、空段、`.`/`..`、反斜杠及控制字符。文件名单独输入，最多 255 UTF-8 字节且不含分隔符。文件大小必须是 u64 范围的十进制**字符串**，前端不经 JavaScript Number 转换。

`sync_options` 复用保存时的领域构造与默认值、规则数量和名称校验。分类使用当前已加载静态配置生成的生产 `Classifier`，所以热重载后重新试跑可能改变结果。目录仅判断祖先名称；文件先分类，再复用 `SyncOptions::evaluate_file`。生产 `includes_directory/includes_file` 同样委托该求值函数，避免两套匹配实现。

返回：

```json
{"included":false,"category":"VIDEO","decision":{"reason":"excluded_directory","pattern":"Extras","component":"Extras"}}
```

`category` 为 `VIDEO/NFO/SUBTITLE/IMAGE`；目录或不支持的扩展名为 null。`decision.reason`：

| reason | 含义与附加字段 |
| --- | --- |
| `included` | 纳入；目录意味着允许遍历，不表示目录内文件全部纳入 |
| `unsupported_extension` | 文件扩展名未被当前分类器接受 |
| `excluded_directory` | 首个命中的祖先（或目录自身），返回 `component` 与 `pattern` |
| `excluded_file` | 文件名命中，返回 `pattern` |
| `video_too_small` | 小于 `minimum_bytes`；相等时通过 |
| `metadata_disabled` | 对应 NFO/字幕/图片下载关闭 |

解释顺序固定为分类→祖先目录→文件名→大小或下载开关。排除规则在领域构造时 trim、排序、去重；同名命中多条时报告规范化顺序中的第一条模式，不返回编辑器行号。通配符与大小写规则维持原义：Unicode 小写匹配、`*`/`?`，只匹配名称。本解释顺序不等同于扫描阶段的审计/采样先后，不承诺某一运行统计会增加。

## 播放分流接口

`POST /api/v1/previews/playback-rules`，JSON 请求体最多 2 MiB：

```json
{
  "rules": [{"action":"origin","clients":["Infuse"],"user_ids":["9007199254740993"],"source_cidrs":["2001:db8::/32"]}],
  "sample": {"client":"infuse","user_agent":"Infuse/8","user_id":"9007199254740993","source_ip":"2001:db8::1"}
}
```

规则数组与保存使用同一个 `PlaybackPolicy::new` 校验。样例 `client/user_agent` 为必填字符串，允许空串；`user_id/source_ip` 可省略或 null。空用户 ID 视为未提供；IP 必须为单个 IPv4/IPv6，不能是 CIDR。客户端名和用户 ID 最多 256 字节，UA 最多 4096 字节，不允许控制字符。用户 ID 始终按字符串精确比较，不是经认证的真实身份。

返回 `{"action":"origin","matched_rule_index":0}`。序号从 **0** 起，UI 显示规则 1；未命中返回 `{"action":"redirect","matched_rule_index":null}`。生产 `action` 和预览均调用 `PlaybackPolicy::evaluate`：首条命中、类别之间 AND、同类列表 OR、空条件匹配全部；客户端名为 ASCII 大小写不敏感的精确匹配，UA 为 ASCII 大小写不敏感子串，用户 ID 精确匹配，CIDR 支持 IPv4/IPv6。缺用户或 IP 时不能命中相应非空条件。

所有输入对象拒绝未知字段。格式、界限、规则或样例错误统一为 400 `bad_request` 安全提示，不回显原始请求或底层解析错误。成功响应只含结果与必要的命中模式/目录，不回显 UA、用户 ID、IP。

## 验证与发布边界

回归覆盖共享求值的一致性、阈值边界、Unicode 名称、规则规范化、首条命中/默认、缺失身份/IP、IPv4/IPv6、大整数、输入界限、管理员/会话/CSRF、无业务写入及无上游请求；控制台验证未保存草稿、修改后的结果失效、迟到响应和移动/桌面布局。真实后端浏览器流程另验证任务创建前的过滤试跑与不改变已保存策略的播放试跑，见 [贯通测试](browser-e2e.md)。

2026-12-06 本地验证（基于 `f12f8d9` 后的本功能增量）：

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check`、Workspace Clippy `-D warnings` | 通过 |
| `cargo test --workspace` | 404 passed、215 ignored；忽略项不计为已执行 |
| PostgreSQL 18 新增接口集成用例 | 显式 `--ignored` 执行 1 项通过；覆盖匿名/CSRF/跨源拒绝、Bearer/会话成功、no-store、错误不回显、请求大小限制，以及业务表、策略修订和上游调用数不变 |
| 真实后端浏览器贯通 | 显式执行 Rust harness 1 项通过；Chromium 内 4 个流程通过（Node 含父 suite 显示 5 passed），包含新建任务前过滤试跑、未保存播放草稿试跑及原有入库/播放/权限流程 |
| 前端 typecheck、lint、build | 通过；重建 `web/dist` 嵌入资产 |
| 完整控制台浏览器回归 | 96 passed，0 failed；包含新增 3 项试跑交互/布局回归 |
| 布局与可访问性 | 390/1440 宽度、浅/深色无横向溢出；长模式换行，试跑后仍可再次编辑规则。截图在本地 `target/web-preview-review/` |

本次实际执行的 PG 用例仅为上述接口与浏览器两项，不宣称重跑全部 215 个忽略测试；未改迁移与部署。日志保存在本地 `/private/tmp/vane-preview-{clippy,tests,pg,e2e,web}.log`。测试使用一次性 PG 18 和本地协议夹具，不修改现有部署。

此功能在候选 `c8178de` 验收之后新增，不能套用该候选的镜像/升级/恢复证据。该阶段按用户要求暂不推送或发布；2026-12-07 用户随后授权发布，包含本功能的 RC8 已完成镜像发布、本机升级和公开获取验证，见 [RC8 发布记录](history/releases/release-0.4.0-rc.8.md)。真机验收继续暂缓。

接续第 6 项实体与规则子批将 `Classifier/SyncOptions` 迁入 `vane-library`，管理试跑、真实观察与物化使用同一份过滤和分类实现；预览仍不写请求、运行、缺失或文件事实。配置格式与样例接口不变，新增归属及受检还原见[入库实体契约](library-requests.md#入库实体与规则归属)。
