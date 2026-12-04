# 稳定运行与多实例运维（2026-12-04，P2）

## 上游接入

MoviePilot 整理完成、115 转存机器人完成回调使用[标准 HTTP / NAS 脚本模板](ecosystem-triggers.md)。接收远端目录路径与独立 Webhook 密钥，沿用任务根边界、锁及配额。模板面向自定义 HTTP 动作，没有声称支持未验证版本的原生载荷。

## 同步历史保留

`VANE_SYNC_RUNS_RETENTION_DAYS` / TOML `sync_runs_retention_days` 为保留天数（0–36500）；`VANE_SYNC_RUNS_RETENTION_COUNT` / `sync_runs_retention_count` 为**每任务**最近终态运行条数（0–10000000）。两项默认 0，表示禁用对应限制，SIGHUP 热生效。示例：

```text
VANE_SYNC_RUNS_RETENTION_DAYS=90
VANE_SYNC_RUNS_RETENTION_COUNT=10000
```

core/all 调度器默认每 30 秒清理一次，每次最多 1000 条。按 `finished_at` 判断天数，按 `finished_at,id` 倒序确定每任务新旧，任一启用限制超出即进入候选。仅清理 COMPLETED、ABORTED_ERROR、DELETE_FROZEN、CANCELLED 且有结束时间的记录；RUNNING、PAUSED_COOLDOWN、所有删除审批审计引用以及仍被 pending / needs_review / 批次运行代次引用的事件记录保留。保护记录可能让实际条数超过上限；终态暂存行随历史删除级联清理。清理不触碰受管文件、同步水印或审批记录。

迁移 `0013_run_retention.sql` 新建 `task_event_totals`，按任务持久化 EVENT 批次、目录请求和合并收益。升级从现有历史回填一次；触发器在审计更新的同一事务累计批次和请求正增量，仅完成的 EVENT 批次计入合并收益。暂停/续扫沿用原批次，重复写相同统计不重复计数；删除历史不减少累计值，任务删除级联移除累计值。API 仍返回十进制字符串，可保留大整数。历史丢失前未写入的采样统计不能回补，崩溃仍可能丢失最后一次采样附近的请求数。整库备份包含累计表。

## 独立监听端口热生效

all 在管理接口保存服务器后跟随路由变更；proxy 在下一份有效快照到达后跟随变更。新增、修改、停用、删除 `media_servers.listen_port` 均动态启停监听器，使用 `proxy_listen` 的 IP 接口及实际端口完成路由匹配。共享端口不重复绑定，同一独立端口的多个 Host 路由共享一个监听器。

监听器退役先停止接收新连接，最多 5 秒排空。被其他进程占用时保存的路由仍有效，固定脱敏日志提示失败，每 5 秒重试；释放占用后自动恢复。Admin、resolver、proxy metrics 保留端口不被改作媒体端口。基本 proxy/Admin/resolver/metrics 监听地址变更仍须重启。Docker 宿主端口映射和防火墙规则由部署系统开放；程序热绑定不会修改 Compose 映射。

原 [0.3.0 验收记录](acceptance-phase3.md#封板边界) 的独立端口重启限制是当时边界，已由本次实现解除，原标签保持。

## 播放分流观测

Admin Bearer 保护的 `GET /api/v1/playback-stats` 返回 `{"items":[...],"scope":"process_lifetime"}`。每项含 `node_id`、`server_id`、可空 `task_id`，以及十进制字符串 `redirects`、`origins`、`transcodes`。服务器详情和任务媒体页按对应范围合并显示比例，使用大整数求和。

计数为成功的播放入口请求：302 记直链；显式策略或 HEAD 透传的成功 2xx 记普通回源；渐进式转码和 HLS master/main 清单的成功 2xx 记转码回源。不计 HLS 分片、失败响应、字幕、PlaybackInfo 和外部/本地版本。包含下载与 Range，**不是播放人数或唯一会话**。能确定任务时归到任务，否则 `task_id=null`；未缓存映射的转码可能只能归到实例，任务页不包含未知任务计数。观测不新增权限查询。

每进程最多 1024 组实例/任务计数，满后忽略新组合，现有组合继续饱和累加，重启重置。路由移除清本地组合，管理查询过滤过期远端实例/绑定。只存 UUID 和计数，不存直链、Token、IP、UA、文件名或播放键。

proxy 快照轮询后用独立 Sidecar Token 向 `POST /internal/v1/proxy/usage` 上报累计快照；接口最多 512 KiB、1024 个无重复组合，ID 与计数必须校验。上报最多等待 2 秒，失败不影响路由更新。core 每节点替换保存，不重复相加；最多 64 个节点、90 秒 TTL，离线/未成功上报节点退出聚合。节点 ID 须唯一。观测仅在内存，core 重启后等待下一次上报，不承诺跨重启审计统计。

all/core 的 `/metrics` 和 proxy metrics 增加 `vane_instance_playback_requests_total{server_id,task_id,action="redirect|origin|transcode"}`；各进程仅导出自身计数，unknown 为未知任务。多 proxy 可用 Prometheus 聚合。两层直链鉴权和 NFO Saver 边界保持。本阶段交付时 NAS 管理使用 REST 和发送脚本；后续独立补充 [vane admin CLI](admin-cli.md)，复用管理接口和既有鉴权。

## 验证记录

2026-12-04：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 和 `cargo test --workspace` 全通过（287 项通过，145 项真实库用例按约定忽略）。独立 PostgreSQL 18 回归通过 4 项清理/计数器边界、1 项旧库原地升级、8 项事件工作器和 1 项播放管理 API；Sidecar 7 项包含真实 proxy 子进程连续热改/撤销端口及统计上报，监听器 2 项验证占用重试和停机释放。代理 42 项通过，补充 HLS 成功计数与失败/分片排除回归；前端 typecheck/lint/build 和 38 项浏览器回归通过，Python 离线回归 16 项通过。客户端真机结果仍按 [P1 矩阵](operations-p1.md#客户端兼容矩阵与验证边界) 标记待测，没有用合成 UA 声称真机兼容。
