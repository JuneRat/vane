# Codex L2 核心链路审计

STATUS: COMPLETE (L2)

- 日期：2026-12-05，Asia/Shanghai；基线 `1149771a746b60ab91fdc4ec07685adafc40a3b8` 加当前工作树，未发现相对 L1 的业务文件状态变化。
- 本轮依据用户明确要求在同一会话继续 L2 与 L3，覆盖技能的“单会话单阶段”限制；其余厂商隔离、业务只读、符号锚点规则继续执行。
- 输入仅为本厂商 [L1](01-macro.md)、L2 清单与项目源码/契约；未读取其他厂商报告。
- 本阶段深读 14 个源码/迁移文件。L1 已核对的入口和 SQL 作为既有证据复用，不声称重新遍历所有实现。

## 1. 五条链路追踪

### A. 配置写入 → 路由发布 → proxy 取链

`admin/servers.rs :: servers_create/server_patch/server_delete`、`admin/tasks.rs :: task_bindings_put` → repository 写入 → `0017_route_config_revision.sql :: bump_route_config_revision` → `reload_after_save` → L1 已核对的 `App::reload_servers/load_server_snapshot` → `SnapshotSync::bootstrap_inner/poll_inner` → `sidecar::resolve` → `DirectLinkResolver::resolve`。

修订触发器覆盖任务插入/删除、本地根更新、实例和绑定变更；修订变化发生在同一数据库写事务中。组合根读取一致快照、版本单调发布，不存在“仅通过内存计数猜测数据库版本”的问题。未发现这条链路在数据库事务内调用外部 HTTP。

L1 的旧授权集合、拒绝快照后仍推进 ETag、快照体积风险仍成立。进一步看到首次快照通过 `Snapshot::checked` 丢弃修订，随后 `ProxyState::new` 使用默认修订，这会使首次和后续应用规则不同；交给 L3 做真实代码的离线 HTTP 探针。

实例 PATCH 是读旧实体、合并请求后全实体保存，未见行锁或 CAS；是否造成并发覆盖须核对 repository SQL，见 CODEX-L2-03。

### B. 停机/请求取消 → Token 刷新 → 持久化

L1 的 `run`/`Scheduler::spawn`/`RunRegistry::drain` → `TokenOrchestrator::load_stored/refresh_locked` → 专用 `PgLockManager` 刷新通道 → `driver.refresh` → `persist` → `CredentialStore::store_refreshed`。

跨进程刷新先获得会话锁，再重读 token_version；外部刷新不在事务内。锁守卫在发送加锁 SQL 前即 armed，未确认解锁时 detach 连接；阻塞文件工作同时持有许可和任务锁租约。这些措施防止取消时把持锁会话错误归还连接池，不能泛化成“存在锁泄漏”。

播放 resolver 的 fetch 已脱离单个请求等待，但 TokenOrchestrator 自身的公共 load/call/refresh 接口没有独立任务所有权。新凭据在 CAS 重试耗尽前仅保存在被等待的 future 中，见 CODEX-L2-01。L3 要确认所有实际调用方的超时/取消入口。

### C. 同步物化 → 四重删除门控 → 审批执行

L1 的 `SyncEngine::run_scoped_full/run_with_guard`、`materialize::run` → `deletes::run` → `unlink_registered`；人工审批为 `approve_pending` → `with_task_lock` → `approve_locked` → `revalidate` → `remote_state` → 执行前 row_version/status 重检 → `unlink_with` → `approve_together`。

FULL 模式在删除模块再次硬检查；目录覆盖、过滤、软删除次数及双预算均可见。审批远端复核在事务外，磁盘闭包保留任务锁租约，最终数据库状态使用短事务；没有把“数据库状态先变为 DELETED 再尝试磁盘操作”作为正常路径。

发现错误分类问题：数据库读取故障和业务版本失效共享 String 错误分支，会关闭待审批记录，见 CODEX-L2-02。SHA1 复核接口另有 `limit=1000`，必须继续核对驱动是否把搜索截断报告为错误；当前不先认定为误删缺陷。

### D. 事件观察 → 持久化任务 → EVENT 入库 → 结果确认/预热

`EventService::spawn_tick/tick/tick_account` → 有界 `snapshot` → `events::commit_observation` → `due_jobs` → `process_batch` → `try_reserve_event_batch` → `attach_batch` → 登记执行 → `finished_links/finish_link`；后续定向预热入口复用 L1 的 `prewarm::tick/targeted_step`。

账号并发上限为 2，单次观察最多 10 页、每页 100 项；部分观察不替换完整观察快照。观察与 hints 入队处于一个事务，事件源 generation 校验在行锁下完成。due_jobs 最多选 2 个任务/64 项，批次结果按 run_generation 确认，旧批次不清掉新 generation。入队会向账号下任务扇出，规模与无界 backlog 仍需要目标负载验证，但本轮未证明已造成数据丢失。

本轮没有重新深入整个预热模块；其 generation、期限和具体媒体端点行为留给未来专项测试，不把入口追踪视为预热全验收。未发现应当在 L3 优先于已定位问题处理的新事件状态缺陷。

### E. 播放观测 → 日志上报 → 缓存 → 诊断 API

L1 的 `sidecar::log_report` → `LogStore::receive/receive_at` → `page`；`logs::router` 对 `/api/v1/logs` 和 `/api/v1/playback-failures` 独立调用实时 Bearer 验证，统一添加 no-store，失败筛选参数不回显原始输入。

远端每次是替换快照，每节点最多 200 条、最多 64 个节点；本地 2000 条；90 秒标记陈旧、1 小时清理。节点名、消息、字段和重复事件 ID 有校验，不能仅凭“接受远端 JSON”声称日志注入。具体字段白名单和新播放诊断的分页/汇总交给 L3 深读。

## 2. L2 新问题

### CODEX-L2-01（P1）：新 Token 持久化前存在取消丢失窗口

锚点：`crates/vane-server/src/token.rs :: TokenOrchestrator::refresh_under_lock`。

```rust
        // writer won the CAS — that winner's pair under the winner's version.
        self.persist(account_id, latest.token_version, fresh).await
```

锚点：`crates/vane-server/src/token.rs :: TokenOrchestrator::persist`。

```rust
                    if attempt >= self.cfg.persist_attempts {
                        self.pending
```

在 refresh 成功后，旧 refresh token 已被替换；`fresh` 先进入有 await 的 CAS/退避循环，只有失败次数耗尽才写入 pending。取消发生在首次 store_refreshed 等待或退避期间时，future 的局部新凭据被丢弃，内存 pending 也未保留它；下一次 load 仍会读出旧版本。与“已缓冲后继续读 pending”不同，当前保护没有覆盖这个前置窗口。

这是公共编排器控制流中的确定缺口；L2 尚未完成真实调用方取消入口与运行复现，L3 应使用 mock 驱动及阻塞 store，通过通知同步取消，确认是否出现同一旧 refresh token 的再次刷新。建议将刷新与落库纳入独立受管理任务，或先记录可恢复的新凭据再跨 await，并保持账号锁与 CAS 一致性。

### CODEX-L2-02（P2）：审批复核将基础设施故障当作业务过期

锚点：`crates/vane-sync/src/approval.rs :: revalidate`。

```rust
        .await
        .map_err(|e| e.to_string())?
```

锚点：`crates/vane-sync/src/approval.rs :: SyncEngine::approve_locked`。

```rust
                Err(reason) => {
                    pending_deletes::resolve(
```

`revalidate` 用 `Result<MediaFile,String>` 同时表达字段/版本不符与查询故障；调用者对任意 Err 写 `SKIPPED_STALE`。如果读取瞬断后下一次写入恢复，原本仍有效的审批会被永久关闭，而文件可能仍为 DELETE_FROZEN。磁盘操作尚未发生，故不是已证实误删；影响是审批可恢复性与审计准确性。L3 应核对 `pending_deletes::resolve` 是否只改审批行，以及还有没有合法的重试入口。

建议将 `Stale(reason)` 与可重试 DbError 分开，只有业务失效时终结审批，基础设施故障保留 PENDING 并向调用者报告失败。

### CODEX-L2-03（P2）：媒体实例 PATCH 缺少并发合并保护

锚点：`crates/vane-server/src/admin/servers.rs :: server_patch`。

```rust
        enabled: body.enabled.unwrap_or(current.enabled()),
    })
```

同函数持久化锚点：

```rust
    media_servers::update(&state.app.pool, &updated, &state.app.key).await?;
    reload_after_save(&state.app).await?;
```

两次 PATCH 同时读取 enabled=true；A 停用实例先提交，B 只修改名称却沿用旧 enabled=true。若 repository 使用全字段 UPDATE，B 会重新启用该实例，并通过 route revision 正常传播；并发换 API Key、上游或 resolver 限制也有同类覆盖风险。

handler 没有传递版本条件，也没有在锁定事务中读取。此项以 repository SQL 复核为确认条件；L3 要核实该条件，不能仅根据函数命名断言 UPDATE 语义。最小方向为读改写置于行锁事务，或显式 CAS / 仅更新请求提供字段。

## 3. L1 发现的续审状态

| L1 ID | L2 状态 |
| --- | --- |
| CODEX-L1-01 | 保留；确认数据库修订触发器不等于请求时权限核对，resolve wire 仍无实例/授权版本。需要明确外部摘流前提。 |
| CODEX-L1-02 | 保留；发现 bootstrap 也丢弃修订，交给 L3 统一复现。 |
| CODEX-L1-03 | 保留；会话锁 Drop 与 blocking 文件锁租约存在，未把停机竞态夸大为文件安全失效。 |
| CODEX-L1-04 | 保留；先沿用 L1 体积模型，L3 可用真实 Snapshot 序列化验证。 |

## 4. L3 Handoff：八个优先文件

1. `crates/vane-server/src/sidecar.rs`：bootstrap 丢弃修订、拒绝快照后的 ETag/健康提交、旧集合取链、实际 JSON 体积。
2. `crates/vane-proxy/src/lib.rs`：快照接受返回值、版本比较、缓存失效副作用与初始版本。
3. `crates/vane-server/src/token.rs`：refresh 成功至 pending 的窗口，取消后是否再次使用旧 token；pending 与并发 CAS 的所有权。
4. `crates/vane-server/src/upstream.rs`：哪些超时会包围 token load/refresh，确认 CODEX-L2-01 能被生产调用触发。
5. `crates/vane-sync/src/approval.rs`：区分数据库故障/业务失效，远端 SHA1 复核截断、不可重试终态与文件操作次序。
6. `crates/vane-db/src/repos/media_servers.rs`：PATCH 是否全行覆写、是否有隐含行锁/CAS；验证 CODEX-L2-03。
7. `crates/vane-server/src/logs.rs`：白名单字段、远端输入限制、排序与游标的稳定性。
8. `crates/vane-server/src/logs/playback.rs`：失败分类、未知 UUID、时间窗口、过滤后汇总与游标分页。

必要的邻接源码须计入 L3 文件预算；前端可选定向追踪诊断页/API client，驱动和 pending_deletes repository 用于排除误报。

## 5. 范围与验证

L2 深读文件：`admin/servers.rs`、`admin/tasks.rs`、迁移 `0017_route_config_revision.sql`、`server/token.rs`、`sync/deletes.rs`、`sync/fsops.rs`、`db/lock.rs`、`sync/approval.rs`、`server/events.rs`、`db/repos/events.rs`、`server/sidecar.rs`、`core/credentials.rs`、`drivers/lib.rs`、`server/logs.rs`，共 14 个（各路径位于对应 `crates/vane-*/src/`，迁移除外）。

本阶段为链路源码核验；没有启动生产服务、连接数据库或使用真实凭据。后续动态探针及其限制写入 L3，不把源码推演标成运行通过。继续按用户授权进入 L3，不进行修复、提交或跨厂商裁决。

续审已完成：[L3 实现审计](03-impl.md) 已运行 6 个探针，确认本报告三项问题的实现条件，并收窄 Token 取消触发范围。媒体实例 repository 全字段 UPDATE、审批 resolve 仅更新审批行均已核实；SHA1 搜索完整性问题登记为 CODEX-L3-02。以上条件不再待查，运行验证与源码确认的区别见 L3。

STATUS: COMPLETE (L2)
