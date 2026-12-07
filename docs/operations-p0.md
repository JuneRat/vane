# 115 无人值守告警与指标（0.4 开发线）

2026-12-04：补齐事件运维闭环，不增加驱动或媒体处理能力。运行方式仍为单 core/all；proxy 不连接数据库，也不重复发送事件告警。

## 事件告警

沿用 `VANE_ALERT_WEBHOOK_URL`、[原生通知格式](operations-p1.md#原生通知)、60 秒轮询、15 分钟领取期限与成功后 24 小时冷却。三类条件独立去重，领取与确认送达均为短 SQL，网络发送不占数据库事务。

| Webhook event | 实体 | 条件与处理 |
| --- | --- | --- |
| `event_auth_required` | account | 事件源 `AUTH_REQUIRED`，即 Cookie 失效并已自动停用；更新账号事件 Cookie，不改变 OAuth 播放凭据。 |
| `event_coverage_gap` | account | `coverage_gap=true`；恢复事件采集，手动扫描受影响目录后明确确认缺口。 |
| `event_needs_review` | task | 至少一个 `needs_review` 提示，`pending_count` 为当前待核对数；在任务事件列表定位目录并核对。普通 pending 不触发此告警。 |

事件源关闭、账号停用或进入配额冷却不会抹去上述未解决事项。更新 Cookie 清除旧的授权告警期限；缺口确认清除缺口及其告警期限。重复相同失败不重置冷却；待核对按任务冷却，新增提示也不在 24 小时内重复通知。旧领取的迟到回执不能覆盖后来的领取或凭据轮换。

每次事件调度在采集之前检查观察窗口，无需等待 115 恢复响应。创建事件源、最近一次完整采集或管理员确认缺口开始新的 24 小时窗口；超出后持久化 `coverage_gap`，包括从未成功采集、自动或手动停用的已配置源。部分采集、Cookie 轮换、HTTP 失败不推进窗口。完整采集恢复后仍保留历史缺口，直至管理员确认。确认后若继续离线满 24 小时会再次提示，避免每次调度立即重新告警。

消息只包含实体 UUID/名称、固定中文处理建议、时间及计数，不包含 Cookie、事件 hint、文件路径或上游回包。通用 Webhook 的既有字段不变，`event_needs_review` 的手机通知显示“待核对”。

## Prometheus

以下 gauge 由 all/core 的受 Admin Bearer 保护的 `/metrics` 导出。按账号/任务批量聚合，无每文件标签；UUID 为唯一实体标签，不使用名称、路径、原始错误、Cookie 或直链。已配置但停用的源和任务仍可观测；没有事件源/预热配置的实体不产生对应序列。

| 指标 | 标签 | 语义 |
| --- | --- | --- |
| `vane_event_queue` | task, status=pending/needs_review | 当前积压数；任务空队列为 0 |
| `vane_event_oldest_pending_seconds` | task | 最老 pending 的等待秒数；空队列为 0 |
| `vane_event_source_enabled` | account | 采集开关，0/1 |
| `vane_event_source_coverage_gap` | account | 待确认的历史观察缺口，0/1 |
| `vane_event_source_last_success_timestamp_seconds` | account | 最近完整采集的 Unix 秒；从未成功为 0 |
| `vane_event_source_issue` | account, issue | EventIssue 固定枚举及 NONE/UNKNOWN，当前状态为 1，其余为 0 |
| `vane_prewarm_enabled` | task, mode=scheduled/automatic | 定时与新入库自动预热开关，0/1 |
| `vane_prewarm_manual_requested` | task | 是否存在手动请求，0/1 |
| `vane_prewarm_state` | task, state | 定时/手动批次的 IDLE/RUNNING/WAITING/COMPLETED/PARTIAL/ERROR/UNKNOWN，当前状态为 1 |
| `vane_prewarm_items` | task, result=checked/warmed/skipped/failed | 当前或上一轮定时/手动批次计数，可归零，不是累计 counter |
| `vane_prewarm_automatic_pending` | task | 自动预热文件/媒体服务器配对数，含等待刷库回执的意向 |
| `vane_prewarm_oldest_automatic_seconds` | task | 最老自动预热意向年龄；空队列为 0 |

自动预热队列与定时/手动批次状态独立。未知 issue 归入 UNKNOWN，未知或损坏预热状态报 UNKNOWN 并省略该任务批次计数，不将原始内容变成标签。年龄指标最低为 0。标签随实体删除消失，监控端按 Prometheus 序列失效语义处理；这些是实时观测，不承诺跨 scrape 的事务快照。

## 迁移与验收

新增 `0014_event_observability.sql`，不修改已执行迁移。`account_event_sources` 增加两个可空告警期限及 `coverage_checked_at`（从 `last_success_at`，或从未成功时的 `created_at` 回填）；`sync_tasks` 增加待核对告警期限；待核对队列增加部分索引。整库备份自动包含新增列。

回归覆盖：三类并发领取、失败后重新领取、过期回执、24 小时冷却、条件消失、Cookie 轮换与代次保护、无成功采集/停用源的缺口检测、确认后重新计时、旧库升级、指标鉴权/作用域/归零/未知状态/敏感内容隔离，以及离线 Mock 接收告警。实际执行结果如下。


2026-12-04 本轮验证：

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked --offline -- -D warnings` 通过。
- `cargo test --workspace --locked --offline`：313 通过、154 忽略；忽略项不算实际数据库验证。
- 一次性 PostgreSQL 18 实测共 152 项通过。工作区 `-- --ignored --skip three_key_modes_restore_real_records_without_running_jobs --skip matching_index_synthetic_measurement --test-threads=1` 首轮发现旧事件测试只回拨 `last_success_at` 的夹具问题；同步回拨独立检测时钟后，重新执行 `vane-sync --test sync_pg -- --ignored --test-threads=1`，48 项全部通过，其余 104 项此前已通过。原 coverage_gap 断言保持。
- 默认测试含新增 2 项离线验证；PG 回归含新增 3 项数据库验证和 1 项管理指标验证。
- 前端 typecheck/lint/build 和 38 项浏览器测试通过，`web/dist` 无差异；Python 部署测试 19 项通过。
- 候选镜像 `vane:observability-test`，`linux/arm64`，ID `sha256:5543613e52c269d05c4d1284b28df2ea8fd371bc71f45370a550adb9ca238c9d`，报告 `vane 0.4.0-dev (a3291f9a1eb568f68f655ffb2e5305544b89cf62-dirty)`。
- 对上述镜像执行 `three_key_modes_restore_real_records_without_running_jobs`：1 项通过，覆盖文件密钥、高熵环境密钥、口令三种模式，并逐列比对恢复的事件源/队列。镜像生产代码与本轮门禁一致；之后只修正上述测试夹具并更新文档。

上述 2026-12-04 批次使用一次性数据库、离线 HTTP Mock 和独立候选镜像，没有修改生产部署；当时仍为开发版，尚未建立正式发布 tag。该批次的 NAS/客户端待办保留在[历史路线图](history/planning/roadmap-0.4.md)，当前发布记录与未完成验证以[项目状态](status.md)为准。
