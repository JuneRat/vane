# 稳定运行与多实例运维（2026-12-04，P2）

## 上游接入

MoviePilot 整理完成、115 转存机器人完成回调使用[标准 HTTP / NAS 脚本模板](ecosystem-triggers.md)。接收远端目录路径与独立 Webhook 密钥，沿用任务根边界、锁及配额。模板面向自定义 HTTP 动作，没有声称支持未验证版本的原生载荷。

## 同步历史保留

R3 本地迁移 `0027` 扩展当前保留配置至业务明细：完整且已替代的观察对象，以及已完成整理的中间审计 payload。身份、幂等与恢复事实保留，未完成和当前证据不清理。新准入和退役接口见[专题](resource-lifecycle.md)。

`VANE_SYNC_RUNS_RETENTION_DAYS` / TOML `sync_runs_retention_days` 为保留天数（0–36500）；`VANE_SYNC_RUNS_RETENTION_COUNT` / `sync_runs_retention_count` 为**每任务**最近终态运行条数（0–10000000）。两项默认 0，表示禁用对应限制。全局设置可保存覆盖并显示来源，恢复静态配置后使用当前加载的启动值；无覆盖时 SIGHUP 热生效，完整契约见 [日常策略设置](admin-policies.md)。示例：

```text
VANE_SYNC_RUNS_RETENTION_DAYS=90
VANE_SYNC_RUNS_RETENTION_COUNT=10000
```

core/all 调度器默认每 30 秒清理一次，每次最多 1000 条。按 `finished_at` 判断天数，按 `finished_at,id` 倒序确定每任务新旧，任一启用限制超出即进入候选。仅清理 COMPLETED、ABORTED_ERROR、DELETE_FROZEN、CANCELLED 且有结束时间的记录；RUNNING、PAUSED_COOLDOWN、所有删除审批审计引用以及仍被 pending / needs_review / 批次运行代次引用的事件记录保留。保护记录可能让实际条数超过上限；终态暂存行随历史删除级联清理。清理不触碰受管文件、同步水印或审批记录。

迁移 `0013_run_retention.sql` 新建 `task_event_totals`，按任务持久化 EVENT 批次、目录请求和合并收益。升级从现有历史回填一次；触发器在审计更新的同一事务累计批次和请求正增量，仅完成的 EVENT 批次计入合并收益。暂停/续扫沿用原批次，重复写相同统计不重复计数；删除历史不减少累计值，任务删除级联移除累计值。API 仍返回十进制字符串，可保留大整数。历史丢失前未写入的采样统计不能回补，崩溃仍可能丢失最后一次采样附近的请求数。整库备份包含累计表。

账号列表快照与事件详情使用同一累计表，按账号归属聚合任务计数；无任务或无事件历史的账号返回字符串 `"0"`。历史清理后累计与队列指标保持各自口径，队列条数不会放大累计值。2026-12-06 修复了账号列表仍从保留的 `sync_runs` 汇总、清理后与详情漂移的问题；无需新增迁移或重新回填已有累计。

## 独立监听端口热生效

all 在管理接口保存服务器后跟随路由变更；proxy 在下一份有效快照到达后跟随变更。新增、修改、停用、删除 `media_servers.listen_port` 均动态启停监听器，使用 `proxy_listen` 的 IP 接口及实际端口完成路由匹配。共享端口不重复绑定，同一独立端口的多个 Host 路由共享一个监听器。

监听器退役先停止接收新连接，最多 5 秒排空。被其他进程占用时保存的路由仍有效，固定脱敏日志提示失败，每 5 秒重试；释放占用后自动恢复。Admin、resolver、proxy metrics 保留端口不被改作媒体端口。基本 proxy/Admin/resolver/metrics 监听地址变更仍须重启。Docker 宿主端口映射和防火墙规则由部署系统开放；程序热绑定不会修改 Compose 映射。

原 [0.3.0 验收记录](history/acceptance/acceptance-phase3.md#封板边界) 的独立端口重启限制是当时边界，已由本次实现解除，原标签保持。

## 播放分流观测

Admin 鉴权保护的 `GET /api/v1/playback-stats` 返回 `{"items":[...],"scope":"process_lifetime"}`。每项含 `node_id`、`server_id`、可空 `task_id`，以及十进制字符串 `redirects`、`origins`、`transcodes`。服务器详情和任务媒体页按对应范围合并显示比例，使用大整数求和。

计数为成功的播放入口请求：302 记直链；显式策略或 HEAD 透传的成功 2xx 记普通回源；渐进式转码和 HLS master/main 清单的成功 2xx 记转码回源。不计 HLS 分片、失败响应、字幕、PlaybackInfo 和外部/本地版本。包含下载与 Range，**不是播放人数或唯一会话**。能确定任务时归到任务，否则 `task_id=null`；未缓存映射的转码可能只能归到实例，任务页不包含未知任务计数。观测不新增权限查询。

每进程最多 1024 组实例/任务计数，满后忽略新组合，现有组合继续饱和累加，重启重置。路由移除清本地组合，管理查询过滤过期远端实例/绑定。只存 UUID 和计数，不存直链、Token、IP、UA、文件名或播放键。

proxy 快照轮询后用独立 Sidecar Token 向 `POST /internal/v1/proxy/usage` 上报累计快照；接口最多 512 KiB、1024 个无重复组合，ID 与计数必须校验。上报最多等待 2 秒，失败不影响路由更新。core 每节点替换保存，不重复相加；最多 64 个节点、90 秒 TTL，离线/未成功上报节点退出聚合。节点 ID 须唯一。观测仅在内存，core 重启后等待下一次上报，不承诺跨重启审计统计。

all/core 的 `/metrics` 和 proxy metrics 增加 `vane_instance_playback_requests_total{server_id,task_id,action="redirect|origin|transcode"}`；各进程仅导出自身计数，unknown 为未知任务。多 proxy 可用 Prometheus 聚合。两层直链鉴权和 NFO Saver 边界保持。本阶段交付时 NAS 管理使用 REST 和发送脚本；后续独立补充 [vane admin CLI](admin-cli.md)，复用管理接口和既有鉴权。

## 脱敏播放访问日志

2026-12-04 增加 `playback_access` 事件，使用现有 tracing 输出到运行日志，默认 `info` 级别即可查看。覆盖客户端 GET/HEAD 播放流、original、下载、HLS/DASH 清单，以及内部 `/p/` 取链请求（含无效路径和方法拒绝）。普通 API、PlaybackInfo、字幕、WebSocket、OPTIONS 预检和视频分片不逐条打印。每个完成到响应头的请求一条：2xx/3xx 为 INFO，4xx/5xx 为 WARN；取消或进程退出导致未生成响应的不保证有记录。

示例（UUID 和耗时为示意）：

```text
2026-12-04T08:00:00Z INFO playback_access listener="client" kind="stream" method="GET" server_id=00000000-0000-0000-0000-000000000001 task_id=00000000-0000-0000-0000-000000000002 action="redirect" reason="direct_play" status=302 failure="none" elapsed_ms=12.5
```

- `listener`：`client` 是面向播放器的代理；`internal` 是媒体服务器内部取链，可能来自后台预热，不能当作用户播放。
- `kind`：`stream` / `download` / `manifest` / `resolve`；`method` 使用固定白名单，自定义方法统一记为 `OTHER`。
- `server_id` / `task_id`：仅使用 Vane UUID；无法确认时为 `unknown`。不额外查库或访问上游补齐身份；内部 shared 入口不推测实例/任务。
- `action`：`redirect` 为 Vane 成功发出的直链跳转，`origin` 为普通回源，`transcode` 为转码回源，`resolve` 为取链失败，`reject` 为前置拒绝或无效直链。上游透传返回的 302 仍记 `origin` / `transcode`，不冒充 Vane 直链命中。
- `reason`：固定分流或失败原因，例如 `direct_play`、`playback_policy`、`head_passthrough`、`unmanaged_source`、`progressive_transcode`、`streaming_manifest`、`internal_resolve`、`missing_token`、`authorization_lookup`、`resolver_scope`、`link_rate_limited`、`resolver_upstream`。
- `status` 是实际 HTTP 响应码；`failure` 是固定状态分类（例如 `unauthorized`、`not_found`、`bad_gateway`、`unavailable`），成功为 `none`。结合 `reason` 区分发生在哪个环节，不从原始错误正文猜原因。
- `elapsed_ms` 从代理中间件收到请求计到响应头就绪，不读取或等待视频正文，不能表示完整下载/播放时长。302 只证明已发出跳转，不证明客户端随后成功访问 115 CDN。

日志不记录请求路径/查询、条目或媒体源 ID、文件名、IP、UA、Host、Token、Cookie、请求/响应头、签名 Location 或原始错误正文。各独立 proxy 输出到自身容器日志；这些逐请求日志不入库，容器历史保留与轮转由容器日志系统负责，管理台播放计数口径保持原样。Web 中的近期副本见下节。

根 Compose 的查看命令：

```sh
docker compose logs --tail=100 -f vane
```

需要降低日志量时，在实际运行进程的环境中设置 `RUST_LOG=info,vane_proxy::access=warn`，保留失败记录；设置 `RUST_LOG=info,vane_proxy::access=off` 关闭这类日志。Docker 应将变量显式加入服务 `environment` 并重建容器；仅添加到未被 Compose 引用的 `.env` 不会传入容器。日志过滤在进程启动时加载，SIGHUP 不重载日志订阅器。

## Web 日志面板

「文件与记录 → 实时日志」（`#/logs`）独立于「运行记录」：运行记录是持久化的同步任务审计；日志展示服务启动、调度、同步/预热异常及逐次播放访问事件。可按日志类型、最低级别、节点和关键词筛选，关键词匹配消息、模块或 `key=value` 字段，例如 `status=302`。支持分页、回到最新、手动刷新及暂停自动刷新；翻到较早页时暂停周期刷新，失败时保留同一查询的旧内容并提示过期，管理员令牌失效后清除页面。

- 本机进程保留最近 **2,000 条**已脱敏记录，满后淘汰最旧项；独立 proxy 每 **5 秒**上报自身最近 **200 条**的替换快照。相同上报不会重复追加；高频期间超出窗口的记录不保证送达。这是近期排障窗口，不承诺完整播放审计。进程重启后重新收集，长期历史继续使用容器日志。
- core 最多缓存 **64 个**独立节点的日志快照；90 秒未成功上报标记「上报超时」，保留最后内容，1 小时后淘汰。节点 ID 必须唯一，不能与 core 相同。尚未升级的 proxy 不上报，因此面板不会显示其日志；查看它自身的容器日志。远端按日志来源时钟排序，应保持节点时钟同步。
- Collector 位于 `vane-server` 组合根，作为现有 tracing 的额外 Layer；与标准输出共用 `RUST_LOG` / `VANE_LOG_LEVEL` 过滤。只收集 Vane 模块，不收集第三方 HTTP/SQL 调试正文。只保存显式审核的固定消息和经过值域校验的字段（UUID、数值、固定类别），不复制请求/响应、URL、路径、文件名、Cookie、Token、原始 error、span 上下文等字段。未知或动态消息显示「动态消息已省略」，并显示被省略的字段数量。新增日志模板或可公开字段需同步审核 `logs/messages.rs` 与 `logs.rs`；不是靠字符串替换猜测凭据。
- `GET /api/v1/logs` 使用实时 Admin Bearer，所有响应 `Cache-Control: no-store`。可选查询：`kind=service|playback`、`level=TRACE|DEBUG|INFO|WARN|ERROR`（最低级别）、`node_id`、`q`（最多 128 字符，不含控制字符）、`before=<UUID>`、`limit=1..200`（默认 100）；非法和未知参数返回固定 400，不回显输入。返回 `items`、`next_before`、`sources` 和 `scope=recent_memory`；记录含 UUID `id`、`node_id`、RFC3339 `at`、`level/kind/target/message`、字符串值 `fields` 和 `omitted_fields`。记录按事件 UUID v7 降序分页；翻页仅覆盖当前仍留在缓存中的记录，旧游标可能返回空页。
- `POST /internal/v1/proxy/logs` 使用独立 Sidecar Token（Admin Token 不可替代），只接收 `{node_id, items}`，最多 1 MiB / 200 条、无重复事件 ID，接收端再次校验消息与字段；无效快照整体拒绝。上报独立于播放与路由快照循环，单次最多 2 秒，失败不影响播放，也不递归打印上报失败日志。无需 Docker socket、文件读取接口、数据库表或新的对外监听端口。

## 播放失败诊断

「播放与诊断 → 播放监控」（`#/playback`）从上述日志缓存中筛选近期 HTTP 4xx/5xx 请求，展示涉及的节点、媒体实例、同步任务、固定失败原因与阶段建议。可按时间、节点、实例、任务、入口、阶段及状态筛选，并跳转到相关日志、部署自检、托管文件管理或实例设置。导航仅预选范围，不自动执行检查或修复；自检页会核对关联实例的任务绑定。

`GET /api/v1/playback-failures` 沿用实时 Admin Bearer 与 `no-store`，无需新配置、数据库迁移或远端网盘请求。汇总覆盖当前筛选内仍在缓存的记录，不受当前分页影响；未知实体不计入对应实体数。缓存容量、过期、重启与日志级别边界沿用日志面板，24 小时窗口不会扩充缓存。内部取链不等于实际用户播放，成功 302 后的 CDN 与解码问题仍需客户端日志。参数、响应与阶段分类见 [播放失败诊断契约](playback-diagnostics.md)。

## core 独立恢复后的 proxy 收敛

数据库恢复可能使 route_config_state 修订低于仍在运行的 proxy。proxy 拒绝低修订时不更新 ETag 或健康时间；持续失配超过 90 秒后健康检查返回 503。确认 core 已使用恢复后的库和正确主密钥启动、路由与绑定无误后，将受影响 proxy 摘流并逐个重启，使其重新 bootstrap；核对实际路由、节点快照标识与 `/healthz` 后再恢复流量。不要仅等待 304，也不要取消单调检查或放宽实例权限。尚未完成首次快照校验的节点不能放流；此流程不要求清除或重置数据库修订计数。

2026-12-05 已在专用临时 PostgreSQL 18 验证真实 pg_dump/pg_restore：修订 3 回退至 2 后，旧 proxy 子进程实际等待 91 秒、90 次轮询未更新 ETag，健康返回 503；停止测试节点并重新启动后健康 200，恢复 Host 路由通过。复现测试为 `pg_restore_snapshot`（默认 ignored），须显式提供专用数据库 URL 与所属临时容器名，见[演练输出](audit/verification/snapshot-restore-pg.txt)。该结果只验证隔离恢复流程，不代表生产环境已执行恢复。

## Token 恢复记录

core 的 `data_dir/token-recovery` 保存数据库暂时无法接收的新 Token 加密对，属于必须保留的运行数据。正常提交后文件自动清除；数据库故障后重启须挂载原 data_dir 并使用原主密钥，启动会先重放 CAS，再开放服务。一个目录仅由一个 core 独占；proxy 不使用它。目录权限 0700、文件权限 0600，不将内容贴入日志或工单。

数据库版本回退、密钥不符、损坏/冲突记录会阻止自动恢复。保留原目录，先确认恢复的数据库与主密钥正确，必要时重新授权；不要删除记录来强行启动，也不要用旧 Token 覆盖当前凭据。回退到没有恢复能力的旧版本前，先恢复写库、完成重放并确认目录为空。现有备份工具的数据库与密钥包不包含此运行目录；数据库不可写期间还应停 core 后单独保护整个 data_dir。旧数据库备份中的 Token 可能已被上游轮换，不能保证可继续登录。

恢复保障从加密文件成功 fsync 后开始。上游已轮换但响应未收到、响应收到至 fsync 完成间的进程强杀、磁盘故障及数据卷丢失仍可能要求重新授权。恢复文件写入失败且数据库写入也失败时会明确报错，内存保留不等于跨退出保障。

## 验证记录

2026-12-06 账号事件累计修复：新增 `console_event_totals_match_details_before_and_after_retention`，先在旧实现复现历史清理后账号快照批次为 `0`、详情仍为 `3`，修复后通过。覆盖多任务聚合、多队列不放大计数、账号隔离、无任务/无事件历史的零值、超安全整数精度的字符串计数、仅成功批次的合并收益、重复进度写入和重复清理。专用 PostgreSQL 18 的 `vane-db --test pg_integration -- --ignored` 共 30 项通过；成功及故障复现后的临时测试库均已清理。fmt、全 Workspace Clippy（`-D warnings`）、默认 Rust 测试全部通过（399 通过、214 按约定忽略），没有新增迁移。本批未执行新候选升级/恢复或真机验收。

2026-12-05 播放失败诊断追加验证：fmt、全工作区 Clippy（`-D warnings`）和默认测试通过（360 项通过、182 项按约定忽略）；新增 5 项后端回归覆盖有效失败与时间窗口、原因分类、精确筛选及分页独立汇总、远端替换/过期/容量、实时管理员鉴权和安全参数错误。前端 typecheck/lint/build 与完整 56 项 Playwright 回归通过，新增 4 项验证筛选/分页、暂停与读取失败保留、401 清除、未知实体与文本转义、跳转预选绑定和导航不触发写操作；390px/1440px 浅深色截图已核对。本轮无迁移，未重跑 PG ignored 或播放器真机验收。

同日本地 `vane:local` 镜像重建并更新单个 Vane 服务，构建标识为 `1149771a746b60ab91fdc4ec07685adafc40a3b8-dirty`。健康检查与数据库连接通过，诊断接口 200/401/非法状态筛选 400 及 `no-store`、嵌入页面资源均核对通过。原 PostgreSQL 容器、Vane 端口与挂载卷保持一致；此次为本地功能验证，不作为正式发布候选或播放器真机验收。

2026-12-04 Web 日志追加验证：fmt、全工作区 Clippy（`-D warnings`）和离线默认测试通过（326 项通过、155 项按约定忽略）；新增回归覆盖原始敏感字段与动态文本排除、日志级别、内存上限/分页、远端快照替换及 TTL、管理员令牌轮换、无缓存响应、Sidecar 鉴权/载荷限制和真实代理拒绝事件。前端 typecheck/lint/build、40 项 Playwright 回归通过，包含日志筛选/分页、暂停刷新、错误保留、401 清除与 390px/1440px 浅深色布局；不将 Mock 回归计为播放器真机兼容验证。本轮无迁移，未重跑完整 PG ignored 集成测试。

2026-12-04 播放访问日志追加验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline -- -D warnings`、`cargo test --workspace --offline` 全部通过（320 项通过、155 项按约定忽略）。新增 7 项离线回归覆盖 GET/HEAD/Range/下载、普通及转码回源、上游 302、不合法直链、鉴权和取链失败、内部入口作用域、敏感字段不入日志、日志级别过滤，以及阻塞上游正文时仍立即记录响应头且保持流式传输。本次未重跑真实数据库、浏览器或候选镜像验收；旧候选镜像尚不包含此功能。

2026-12-04：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 和 `cargo test --workspace` 全通过（287 项通过，145 项真实库用例按约定忽略）。独立 PostgreSQL 18 回归通过 4 项清理/计数器边界、1 项旧库原地升级、8 项事件工作器和 1 项播放管理 API；Sidecar 7 项包含真实 proxy 子进程连续热改/撤销端口及统计上报，监听器 2 项验证占用重试和停机释放。代理 42 项通过，补充 HLS 成功计数与失败/分片排除回归；前端 typecheck/lint/build 和 38 项浏览器回归通过，Python 离线回归 16 项通过。客户端真机结果仍按 [P1 矩阵](operations-p1.md#客户端兼容矩阵与验证边界) 标记待测，没有用合成 UA 声称真机兼容。
