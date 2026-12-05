# Codex L1 宏观架构审计

STATUS: COMPLETE（仅 L1；不代表 L2/L3 或发布验收完成）

- 厂商标识：`codex`，问题前缀 `CODEX`。
- 日期：2026-12-05，Asia/Shanghai。
- 基线：`main` @ `1149771a746b60ab91fdc4ec07685adafc40a3b8`，版本 `0.4.0-dev`，包含当前未提交改动。
- 路由：首次审计，已完成 L0 自动前置和本厂商 L1；未读取其他厂商报告，未修改业务代码、提交或执行修复。
- 方法：项目约束与设计契约对照、清单/CI/部署检查、14 个源码文件的定向深读。源码事实与风险推演分开标识；未将历史测试结果当成本轮结果。
- 共享输入：[仓库快照](../00-repo-snapshot.md)、[静态扫描](../00-static-scan.md)。

## 1. 系统画像与总体判断

Vane 是面向自托管 NAS 的网盘媒体入库与 Direct Play 302 系统，默认模块化单体，也支持单 core 与多个无状态 proxy。

技术栈为 Rust Edition 2024 / Tokio / Axum / Hyper / reqwest-rustls / SQLx / PostgreSQL 18，管理台采用 React / TypeScript / Vite；以 Docker Compose 部署。此处记录仓库选型，不作外部版本新旧或 CVE 安全性判断。

六 Crate 声明依赖符合 AGENTS.md：core 为底层；drivers、db、proxy 各自只依赖 core；sync 依赖 core/drivers/db；server 是唯一组合根。未发现生产依赖循环或禁止的跨 Crate 依赖。同步层使用 SQLx 属于现有架构选型，不能仅凭直接依赖 SQLx 判为越层。

数据库保存账号、任务、文件归属和运行意向；core 集中持有凭据、配额、取链缓存与刷新编排。proxy 接收脱敏路由策略，保留客户端权限/映射缓存，通过独立 Sidecar Bearer 调用 core。控制面默认私有发布；Admin、Webhook、Sidecar 分别承担独立鉴权。审阅范围内没有发现全局鉴权缺失，不能据此推定所有端点已完成安全审计。

已有较好的工程基础：工作区 lint、独立 PG 集成测试、版本化迁移、只读一致性路由快照、领域还原、文件意向恢复及备份演练均有明确设计和 CI 入口。主要架构风险集中在**快照分发与当前授权之间的关系**、**恢复后快照的接受确认**和**后台任务停机顺序**。

## 2. L1 问题清单

| 编号 | 级别 | 问题 | 证据强度 |
| --- | --- | --- | --- |
| CODEX-L1-01 | P1 高危 | Sidecar 取链授权依赖边缘传来的旧任务集合，撤权没有服务端强制时限 | 接口与 SQL 已核对；网络故障场景待 L2 回归 |
| CODEX-L1-02 | P1 高危 | 较低修订未安装，却提交 ETag 并刷新健康时间 | 控制流已核对；恢复场景待 L2 回归 |
| CODEX-L1-03 | P2 改进 | 调度生产者未纳入停机汇合，排空后仍存在派发窗口 | 生命周期控制流已核对；竞态待确定性测试 |
| CODEX-L1-04 | P2 改进 | 路由快照重复携带全任务根，集合上限与总大小上限不匹配 | 结构与阈值已核对；有离线体积测量 |

未发现经本轮证据支持的 P0 架构硬伤，不触发 STOP_AT_L1。以上是 L1 排序，不是修复裁决或已完成的攻击复现。

### CODEX-L1-01（P1）：旧任务集合仍可成为 core 的取链授权依据

**锚点 A：`crates/vane-server/src/sidecar.rs :: ResolveWire`（约 450 行）**

```rust
    play_key: String,
    allowed_tasks: Option<Vec<uuid::Uuid>>,
```

**锚点 B：`crates/vane-server/src/sidecar.rs :: resolve`（约 491 行）**

```rust
    let tasks = wire
        .allowed_tasks
```

**锚点 C：`crates/vane-db/src/repos/media_files.rs :: RESOLVE_SCOPED_SQL`（约 406 行）**

```rust
         FROM media_files
         WHERE driver_kind = $1 AND play_key = $2 AND status = 'ACTIVE' AND task_id = ANY($3::uuid[])
```

**现状。** Sidecar 请求只有 driver/play_key/allowed_tasks/UA/IP/class，没有媒体实例身份或已应用的授权修订。core 将请求中的集合转换后直接交给 resolver；`DirectLinkResolver::resolve` 每次仍检查 ACTIVE 文件和账号状态，但数据库查询不重新核对该媒体实例的当前任务绑定。快照同步失败时保留旧表；`SnapshotHealth` 的 90 秒阈值只控制运维健康接口，没有接入取链请求的准入。

**触发与风险。** proxy 已接受实例 S 对任务 T 的授权；管理员撤销 S→T 或停用 S，文件和账号仍 ACTIVE。若快照拉取持续失败/无法解码，而 `/internal/v1/proxy/resolve` 仍可访问，旧 proxy 可以继续提交 T。只要客户端仍通过上游媒体库鉴权，core 仍可能发放新直链。正常轮询也存在传播窗口，异常情况下这个窗口依赖外部摘流，不存在应用内强制上限。该结论不假设 Sidecar Token 泄露，也不把 CDN 已发放直链的自然有效期算入撤权漏洞。

**契约差距。** `docs/architecture.md §3.2` 将实例任务作用域定义为硬隔离；§9 同时规定保留旧快照并由运维摘流。这两个承诺需要明确共同的撤权时限，健康信号本身不能完成授权失效。

**建议。** 为代理取链显式携带实例身份和授权版本，由 core 按当前绑定收窄任务集合或拒绝过期版本；共享内部 resolver 应保留独立、明确的信任模式。若允许短期旧授权，必须定义并在请求路径执行租约期限。不要通过信任请求方自报集合扩大当前授权。

**L2 验证。** 使用 mock 媒体服务器与隔离 PG，分别阻断快照接口、制造无效快照，同时保持 resolve 可达；撤销绑定/禁用实例后验证新取链不再成功。覆盖正常轮询窗口、90 秒陈旧及已有 CDN 缓存命中。

### CODEX-L1-02（P1）：拒绝安装的旧修订被报告为健康且已同步

**锚点 A：`crates/vane-proxy/src/lib.rs :: ProxyState::set_snapshot_versioned`（约 254 行）**

```rust
            if revision < old.config_revision {
                accepted = false;
```

**锚点 B：`crates/vane-server/src/sidecar.rs :: SnapshotSync::poll_inner`（约 797 行）**

```rust
        self.proxy.set_snapshot_versioned(cfg, table, revision);
        *self.etag.lock().unwrap_or_else(|e| e.into_inner()) = etag;
```

**锚点 C：同函数的 304 分支（约 774 行）**

```rust
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            self.health.mark(Instant::now());
```

**现状。** `set_snapshot_versioned` 用 bool 报告是否接受快照，调用者忽略返回值，无条件保存响应 ETag、刷新健康时间并返回 `Ok(true)`。快照只有数据库修订号，没有区分不同恢复世代。

**触发与风险。** proxy 已应用修订 100，core 数据库单独恢复到修订 80，proxy 进程继续运行。收到 80 时拒绝安装，却保存 80 的 ETag；此后 core 可持续返回 304，proxy 一直保留 100 的路由/授权/上游地址，同时健康为 200、同步指标为成功或未变更。直到 core 修订追平、proxy 重启或其他明确恢复动作，路由可能一直不收敛。相比 CODEX-L1-01 的旧授权问题，此项还会让外部基于健康的摘流失效；即使旧配置只是错误上游，也会产生持续播放故障。

**边界。** 完整重启所有 proxy 可以清除该内存状态；本项针对 core 单独恢复/切换的情形，不声称现有隔离备份演练必然失败。并发乱序响应也会触发同一忽略返回值分支，但是否持续失配取决于后续响应。

**建议。** 仅在确认快照已安装或与当前已安装快照等价时更新 ETag/健康；将拒绝安装与成功同步区分。恢复协议需要明确 epoch 或协调重启，不能只允许一个可能回退的数据库计数器无限单调增长。

**L2 验证。** 建立 100→80→304 序列，断言已应用版本、缓存 ETag、健康和同步指标一致；同时测试并发乱序和版本正常前进，避免通过取消单调检查修复而引入回滚覆盖。

### CODEX-L1-03（P2）：停机排空缺少生产者停止屏障

**锚点 A：`crates/vane-server/src/main.rs :: run`（约 375 行）**

```rust
    Scheduler::spawn(
        Arc::clone(&app),
```

**锚点 B：`crates/vane-server/src/scheduler.rs :: Scheduler::spawn`（约 173 行）**

```rust
                    _ = tokio::time::sleep(scheduler.cfg.tick) => scheduler.tick().await,
                    _ = shutdown.changed() => break,
```

**锚点 C：`crates/vane-server/src/app.rs :: RunRegistry::drain`（约 119 行）**

```rust
        let handles = std::mem::take(&mut *self.handles.lock().unwrap_or_else(|e| e.into_inner()));
        for h in &handles {
```

**现状。** 主程序没有保存并等待 Scheduler 的 JoinHandle。进入 tick 分支之后，其数据库操作、dispatch 不与 shutdown 信号竞争；`RunRegistry::spawn` 没有停止接收状态。排空先等当前活动数，再一次性取出当时的 handles；这不是停止派发的屏障。

**触发与风险。** SIGTERM 时 scheduler 正在等待数据库，当前 registry 为空或已排空；scheduler 随后恢复并派发新 run，该 run 可以不在已经取走的 handles 中。进程可能进入关池/退出时才中断这批新任务，停机行为依赖时序。另有最终 quota flush 和关池等待没有全局截止时间，不能把局部 `GRACE` 等同于整个停机流程的上限。本轮没有证据证明这会绕过文件锁或损坏数据，故列 P2。

**建议。** 先关闭新的工作准入，保存并汇合所有生产者，再排空已登记任务，最后清理连接。把各阶段放在明确的总停机预算内；预算耗尽时仍遵守文件操作锁租约和 token 原子持久化边界。

**L2 验证。** 在 scheduler 查询之后、spawn 之前设置确定性暂停点；发送 shutdown 并完成 drain，再释放暂停点，确认不再派发。补充数据库写阻塞时的退出上限测试，而非仅测已有 run 的 abort。

### CODEX-L1-04（P2）：快照重复传输全任务根与总大小限制不匹配

**锚点 A：`crates/vane-server/src/app.rs :: load_server_snapshot`（约 665 行）**

```rust
            task_roots: Arc::clone(&task_roots),
            path_prefix_map: Arc::from(server.path_prefix_map().to_vec()),
```

**锚点 B：`crates/vane-server/src/sidecar.rs :: Snapshot::capture`（约 90 行）**

```rust
                let mut task_roots: Vec<_> = s
                    .task_roots
```

**锚点 C：`crates/vane-server/src/sidecar.rs :: read_json`（约 631 行）**

```rust
    while let Some(chunk) = response.chunk().await.map_err(|_| SidecarError)? {
        if bytes.len() + chunk.len() > BODY_LIMIT {
```

**现状。** core 进程内每实例共享同一份全任务根 Arc，但序列化时逐实例复制为独立 Vec，线上快照大小随实例数×全任务数增长。接收端只允许 2 MiB，总体积限制与 256 实例 / 每实例 10000 任务根的集合限制没有一致的容量约束；core 的 snapshot handler 没有在输出前拒绝超长快照。

**测量与风险。** 按当前字段形状离线编码，40 实例×1000 根、每实例仅一个授权任务，紧凑 JSON 为 2,491,619 bytes，超过 2,097,152 bytes。此项证明组合规模可以超限，不代表目标 NAS 已出现该规模，也不是 Rust 端到端复现。超限后新 proxy 首份快照启动失败，已有 proxy 保留旧路由并进入同步失败路径。

**建议。** 在快照顶层只传一份全任务根，实例只携带授权关联；或在配置写入前以真实序列化大小做容量校验，返回明确错误并保留可分发配置。保留全任务根用于消歧的语义，不能为缩包而直接改成仅授权根。对接近边界的配置补充契约测试。

## 3. 未升级为缺陷的观察与 Deferred

- FULL 物化仍读取完整 staging、存量实体与路径集合；部分同步也保留全任务本地路径。此容量边界已在 `docs/architecture.md §8.2` 和 `docs/validation-0.4.md` 明确记录，且 NAS 规模验收尚未完成。本轮不把已声明的线性内存开销重复升级为新 P1，也不把索引微基准视为端到端容量证明。
- `vane-core` 直接包含 Prometheus 指标实现，是领域与观测后端的耦合点；没有证据显示当前造成行为缺陷，不建议为审计拆分而重构。
- 架构技术栈表提到的部分库与当前 Cargo 声明存在表述滞后，历史阶段验收也不是当前工作树证据；本轮只将其视为文档维护项。
- prepare 脚本的项目发现错误和退出码丢失属于审计工具问题，已在 L0 记录；不混入 Vane 业务问题编号。
- 当前未提交的播放诊断实现未在 L1 深读。日志脱敏、异步上报、筛选 API 和新前端入口需要在后续阶段审查；本轮 web 静态检查不证明这些行为安全。
- 未覆盖外部依赖漏洞、真实客户端/网络环境、NAS 长稳、数据库执行计划和全量测试；不存在“审计已证明全项目安全”的结论。

## 4. 验证与读取范围

本次 Clippy 基础扫描完成且无告警，TypeScript 与 ESLint 均 exit 0；具体命令及缺口见 [L0 静态扫描](../00-static-scan.md)。没有运行完整 Rust/PG/浏览器回归，也没有为审计新增业务测试。

定向深读源码为以下 **14 个文件**，未达到 15 文件上限；清单/设计文档/文件库存统计另计：

1. `crates/vane-server/src/app.rs`
2. `crates/vane-server/src/main.rs`
3. `crates/vane-server/src/admin/mod.rs`
4. `crates/vane-server/src/sidecar.rs`
5. `crates/vane-server/src/resolver.rs`
6. `crates/vane-server/src/listeners.rs`
7. `crates/vane-server/src/scheduler.rs`
8. `crates/vane-server/src/lib.rs`
9. `crates/vane-server/src/prewarm.rs`
10. `crates/vane-sync/src/pipeline.rs`
11. `crates/vane-sync/src/materialize.rs`
12. `crates/vane-db/src/pool.rs`
13. `crates/vane-db/src/repos/media_files.rs`
14. `crates/vane-proxy/src/lib.rs`

审计开始时已有未提交改动：`.gitignore`；`crates/vane-server/src/logs.rs` 和未跟踪 `logs/playback.rs`、`logs/playback/`；`docs/architecture.md`、`docs/operations-p2.md`、`docs/roadmap-0.4.md`，以及未跟踪的竞争分析和播放诊断文档；`web/dist/assets/app.css`、`app.js`；`web/src/api/types.ts`、`main.tsx`、`pages/Diagnostics.tsx`、`pages/LogsPage.tsx`、未跟踪 `pages/PlaybackFailuresPage.tsx`；`web/tests/console.test.mjs`。本轮只新增/补正 `docs/audit/`。

## 5. Handoff：交给 L2 的五条核心链路

按顺序追踪；没有计划重写或废弃的模块，不适用结构性熔断后的存活链路限流。不要为排查而绕开用户鉴权、减少文件安全校验或扩大内部信任面。

1. **路由配置写入 → 快照发布 → 边缘授权 → core 取链。** 已读入口：`crates/vane-server/src/app.rs :: App::reload_servers / load_server_snapshot`、`sidecar.rs :: SnapshotSync::poll_inner / resolve`、`crates/vane-server/src/resolver.rs :: DirectLinkResolver::resolve`。优先验证 CODEX-L1-01/02/04，并追踪管理端保存与 `route_config` 修订的同事务关系、实例停用/绑定撤销、过期权限缓存及 core 单独恢复。先验证已知端点，新增文件按 L2 15 文件预算计数。
2. **信号停机 → 停止调度 → 工作登记 → Token 刷新持久化。** 已读入口：`crates/vane-server/src/main.rs :: run`、`scheduler.rs :: Scheduler::spawn`、`app.rs :: RunRegistry::spawn / drain / App::shutdown`、`resolver.rs :: DirectLinkResolver::resolve`。复核 CODEX-L1-03，向 `token.rs`、`vane-db/src/lock.rs` 追踪取消后凭据落库和锁释放；这些目标文件本轮未深读，不预判其实现有问题。
3. **手动目录同步/部分入库 → staging → 文件意向 → 删除审批。** 已读入口：`crates/vane-sync/src/pipeline.rs :: SyncEngine::run_scoped_full / run_with_guard`、`materialize.rs :: run`。继续核对目录作用域、失败扫描零删除、过滤恢复、移动冲突、事务外网络与 blocking 文件操作锁租约；目标 `deletes.rs`、`approval.rs`、`fsops.rs` 按需要展开。
4. **事件采集 → 持久化任务队列 → EVENT 入库 → 定向预热。** 已读入口：`crates/vane-server/src/scheduler.rs :: Scheduler::tick`、`crates/vane-sync/src/pipeline.rs :: SyncEngine::try_reserve_event_batch`、`crates/vane-server/src/prewarm.rs :: tick / targeted_step`。继续核对 Cookie 失效、事件缺口、重复批次、取消恢复及预热 generation/任务绑定；本轮未深读事件 service/repository，不把文档不变量视作实现已证。
5. **播放观测 → proxy 日志上报 → core 缓存 → Admin 诊断。** 已读入口：`crates/vane-server/src/sidecar.rs :: log_report`、`crates/vane-server/src/admin/mod.rs :: router_with`。后续展开当前脏树的 `logs.rs`、`logs/playback.rs` 及对应前端入口；优先核对脱敏、独立鉴权、节点身份、缓存容量/过期与分页汇总一致性。该链路的深入实现审计可在 L2 点名后交给 L3。

每轮继续保留厂商隔离和符号锚点；需要超过文件预算时写明 PARTIAL，不把未查链路标成通过。

**后续进度：** 用户已明确要求在本会话继续，现已完成 [L2](02-flows.md) 与 [L3](03-impl.md)。L1 四项发现的运行补证与边界以 L3 为准；未执行跨厂商裁决或修复。

STATUS: COMPLETE (L1)
