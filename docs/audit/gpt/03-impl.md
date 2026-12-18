# GPT L3 具体实现审计

- **Vendor**：`gpt`；本报告编号使用 `GPT-L3-*`。
- **阶段与日期**：L3；2026-12-05，Asia/Shanghai。
- **路由**：已有 [GPT L1](01-macro.md) 与 [GPT L2](02-flows.md)，本轮只推进 L3；未进入裁决或修复。
- **基线**：沿用 L2 报告所记 HEAD `1149771a746b60ab91fdc4ec07685adafc40a3b8`。审阅对象是本轮读取时的工作树；本轮未重新运行 Git 状态检查。
- **隔离说明**：本轮没有打开任何其他厂商目录中的报告。但路由检查时误读了共享 [L0 仓库快照](../00-repo-snapshot.md) 与 [L0 静态扫描](../00-static-scan.md)；静态扫描含 `CODEX-L1-04` 的摘要引用。该读取超出 L3 指定材料范围，因此标记 `ISOLATION: LIMITED`。下列实现结论均以本轮源码锚点为依据；不把任何跨厂商内容作为证据或独立共识票。L2 已披露的 GPT-L2-03 隔离限制继续有效。
- **写入边界**：只新增本报告；未改业务代码、配置或项目规范，未提交 Git。
- **验证边界**：静态追踪并发与状态路径；未运行测试、故障注入、真实数据库或部署验证。

## 1. L3 问题清单

本轮记录 5 个实现层问题，其中 3 个是既有 L1/L2 根因的源码确认或触发条件扩展。裁决时按下文映射去重，勿将 L3 编号重复计为独立根因。

### GPT-L3-01 · P1 · 多 worker 可能持久化包含未提交页进度的全局检查点

**锚点 A**：[pipeline.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs) :: `bfs_worker`。

```rust
                    s.advance(worker, next_offset, queued);
                    s.snapshot()
                };
                ctx.commit_page(&items, &records, &serde_json::to_value(checkpoint)?).await?;
```

**锚点 B**：[sync_runs.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/sync_runs.rs) :: `commit_page`。

```rust
    stage_items(&mut tx, run_id, items).await?;
    sqlx::query("UPDATE sync_runs SET bfs_checkpoint = $2 WHERE id = $1")
```

**根因与触发**：每个 worker 在共享 `BfsState` 锁内推进自己的游标，并立即复制整个队列与所有 worker 游标；离开状态锁后才提交本页 staging 和该快照。数据库事务保证“某一页 staging 与它携带的快照”原子提交，却没有让共享状态快照与多个 worker 的数据库提交按同一顺序串行，也没有检查快照版本是否包含已提交的所有前序页。

例如 worker A 已将页 A 的游标推进到下一页，但在提交前被调度挂起；worker B 随后推进并取得包含 A 新游标的快照，提交页 B 与该快照；进程此时退出、而页 A 尚未提交。恢复时 checkpoint 已越过页 A，但 `sync_run_items` 中没有页 A 的记录。若这是无失败计数的 FULL 扫描，漏掉的远端文件可能被差分阶段误认为缺失，之后进入既有删除宽限与预算流程。

**最小修复方向**：让持久化检查点只代表 staging 已提交的连续进度，例如用单一提交序列化屏障，或设计带版本/确认的分 worker checkpoint；不能只依赖单页事务。补充可控屏障的双 worker 回归场景：A 先推进后暂停，B 提交后模拟崩溃，确认恢复不会跳过 A 页。

**验证状态**：调用顺序和事务边界已静态确认；未执行并发故障注入。

### GPT-L3-02 · P1 · 历史登记路径无法证明当前目录项仍归 Vane 所有

**对应既有问题**：`GPT-L2-01`；本编号用于 L3 实现证据，裁决时与该问题合并。

**锚点 A**：[materialize.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs) :: `ensure_owned_content`。

```rust
            let current = fsops::read_regular(&dir, &name, fp_for_fs.max_bytes())?;
            match current {
```

```rust
                    if let Some(expected) = &repair_expected
                        && !matches!(current, ReadOutcome::Content(ref content) if expected.matches(&aliases, content))
```

该归属指纹校验只在 `ctx.repair` 时构造；普通受管更新对不同的常规文件继续写临时文件并通过 `rename_replace` 覆盖目标。`ensure_owned_content` 的调用点包括普通 STRM/元数据更新及被阻塞移动后的原路径更新。

**锚点 B**：[deletes.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/deletes.rs) :: `unlink_registered`。

```rust
                Ok(dir) => fsops::unlink_file(&dir, &name)?,
                Err(error) if fsops::is_not_found(&error) || fsops::is_not_dir(&error) => {}
```

**锚点 C**：[approval.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs) :: `unlink_with`。

```rust
                Ok(dir) => fsops::unlink_file(&dir, &name)?,
                Err(error) if fsops::is_not_found(&error) || fsops::is_not_dir(&error) => {}
```

**锚点 D**：[materialize.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs) :: `move_row`。

```rust
            match fsops::rename_noreplace_between(&from_dir, &from_name, &to_dir, &to_name) {
                Ok(()) => Ok(MoveFsOutcome::Moved { swept }),
```

移动源成功时没有先确认当前源内容仍匹配数据库行的强指纹。`dirfd`、`O_NOFOLLOW` 和目标 `NOREPLACE` 保护路径遍历及目标不被覆盖，但不证明登记路径下的当前对象仍是 Vane 原先创建的对象。

**影响与边界**：已登记文件被媒体用户或外部工具替换后，同一路径可能被普通更新覆盖、FULL 自动删除或审批删除；重命名时也可能把外部替换对象移走。触发仍要求数据库中存在该受管路径，不能据此推断未登记文件会被扫描或删除。对抗 syscall 前并发替换需要明确信任边界，单次 `stat` 不能证明消除了竞态。

**最小修复方向**：让更新、移动和删除采用一致的当前对象归属策略；不能证明归属时保留磁盘对象并记录冲突。强指纹不足或不可用时必须显式 fail closed。覆盖外部替换后自动删、审批删、普通更新及移动，并确认校验失败不会只把数据库标记为成功。

### GPT-L3-03 · P2 · 审批复核在远端请求前将 Sync breaker 记为成功

**对应既有问题**：`GPT-L2-02`；本编号与其合并。

**锚点 A**：[approval.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs) :: `RecheckCtx::acquire`。

```rust
            .await
            .map_err(|e| SyncError::RecheckAborted(format!("quota: {e}")))?;
        self.governor.on_success(self.account_id, crate::Domain::Sync);
```

**锚点 B**：[approval.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs) :: `recheck_once`。

```rust
            ctx.acquire().await?;
            let hits = ctx.driver.search_by_sha1(creds, sha1, task.remote_root_id(), 1000).await?;
```

无 SHA1 的列目录路径也在真实驱动调用前执行相同准入。配额器 [QuotaGovernor::on_success](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/quota.rs) 明确会关闭半开 breaker 并启动 AIMD 恢复；审批模块的真实驱动失败路径没有对应的 `on_rate_limited` 反馈或同步冷却持久化。

**触发与影响**：复核请求实际返回 429 时，共享 governor 已先收到一次成功信号；该失败不会按 Sync 状态机开启冷却，后续审批或同步可能缺少正确退避，且半开探测状态和观测数据偏离实际结果。失败条目仍留待复核，本项不表示未验证文件被当作缺失。

**最小修复方向**：仅在远端调用成功后报告成功；将真实 429 反馈给共享 governor 和对应冷却持久化路径，不把本地准入拒绝误报为上游 429。

### GPT-L3-04 · P2 · 被拒的内存新凭据可能让恢复入口退回数据库旧凭据

**对应既有问题**：`GPT-L2-03`；本编号与其合并，保留 `ISOLATION_LIMITED`，不得作为独立厂商共识票。

**锚点 A**：[token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs) :: `TokenOrchestrator::refresh_rejected`。

```rust
        let stored = self.store.load(account_id).await?;
        if stored.credentials.access_token().expose() != rejected.access_token().expose() {
            return Ok(stored.credentials);
```

**锚点 B**：[token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs) :: `TokenOrchestrator::refresh_under_lock`。

```rust
        if let Some(buffered) = self.try_persist_pending(account_id).await? {
            return Ok(buffered);
```

当新凭据 B 已由刷新返回但因写库失败留在进程内 pending、数据库仍是 A，而 B 随后被上游拒绝时，`refresh_rejected(B)` 先读到 A；仅凭 access token 不同便返回 A，且不会进入检查 pending 的锁内路径。此时调用方可能再次使用失效凭据；pending 仍留在内存，故不等同于刷新凭据永久丢失。

**最小修复方向**：让被拒恢复入口先在账号互斥下解决 pending 与存储版本，只有确认数据库版本确实领先时才把存储凭据当作并发赢家；不能仅以 token 字符串不同推断新旧。

### GPT-L3-05 · P1 · 停机超时强制 abort 可在 pending 登记前丢弃已刷新凭据

**对应既有问题**：`GPT-L1-01`；这是同一“刷新后的新凭据尚未持久化且无进程外恢复记录”根因的触发条件扩展，裁决时合并，不另计根因。

**锚点 A**：[pipeline.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs) :: `RunCtx::refresh_creds`。

```rust
            .creds
            .refresh_rejected(self.account_id, rejected)
            .await
```

**锚点 B**：[token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs) :: `TokenOrchestrator::persist`。

```rust
                    if attempt >= self.cfg.persist_attempts {
                        self.pending
```

在达到重试上限前，fresh pair 只在 `persist` Future 的局部状态中；它仅在重试耗尽分支插入进程内 `pending`。与此同时，[App::shutdown](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/app.rs) 会等待 `RunRegistry::drain(grace)`，而 [RunRegistry::drain](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/app.rs) 到期后对未结束任务调用 `abort()`。事件同步运行确实经 `runs.spawn` 执行 [ReservedRun::run](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/events.rs)。因此，在上游刷新已返回成功、数据库保存/退避仍未完成且尚未登记 pending 时，停机宽限到期可以直接丢弃 Future 中的 fresh pair。数据库仍保存已失效旧 refresh token；重启后无法重建新凭据。

**最小修复方向**：把远端轮换后的凭据交接纳入可恢复的临界区，至少确保任务取消/停机不会在“已收到新凭据、尚未存储或缓冲”时丢弃唯一副本；仍须如 L1 所述承认“上游已轮换但响应未收到”的跨系统窗口不可完全消除。验证覆盖重试 await、退避和停机强制 abort 的交错。

## 2. 既有问题复核与去重映射

| 既有编号 | L3 结论 | 去重 / 限制 |
| --- | --- | --- |
| `GPT-L1-01` | P1 保留；新增强制 abort 在 pending 登记前丢失 fresh pair 的触发条件 | 与 `GPT-L3-05` 合并为同一持久性根因 |
| `GPT-L1-02` | P2 条件性风险保留：snapshot 失败时继续保留最后有效路由，健康状态不直接强制拒绝播放请求 | 实际部署摘流和播放监听接线未复核；仍依赖 L2 给出的部署触发条件 |
| `GPT-L1-03` | P2 已知容量限制保留 | 未进行 RSS 或大任务压测，不新增 OOM 门槛结论 |
| `GPT-L1-04` / `GPT-L1-05` | P2 部署治理项沿用 | 本阶段未重新审查 Compose、角色权限或 URI 连接验证 |
| `GPT-L2-01` | 源码路径确认仍存在 | 与 `GPT-L3-02` 合并 |
| `GPT-L2-02` | 配额成功回报发生在远端调用之前，语义已由 governor 实现确认 | 与 `GPT-L3-03` 合并 |
| `GPT-L2-03` | 源码控制流确认；pending 被拒后可读旧数据库凭据 | 与 `GPT-L3-04` 合并；`ISOLATION_LIMITED` 延续 |

EVENT 目录列表的递归与页/目录上限、source 停用后的终态补偿、审批事务与磁盘 unlink 之间的崩溃一致性，本轮没有形成新问题结论；相关数据库和管理入口尚未审阅，不将条件性疑点升级为已证缺陷。

## 3. 覆盖、续审结论与验证

### 3.1 首轮审阅

首轮深入读取 15 个 Rust 源文件，达到单轮预算：

1. `crates/vane-sync/src/pipeline.rs`
2. `crates/vane-db/src/repos/sync_runs.rs`
3. `crates/vane-sync/src/materialize.rs`
4. `crates/vane-sync/src/approval.rs`
5. `crates/vane-server/src/token.rs`
6. `crates/vane-server/src/sidecar.rs`
7. `crates/vane-server/src/events.rs`
8. `crates/vane-sync/src/events.rs`
9. `crates/vane-sync/src/bfs.rs`
10. `crates/vane-sync/src/deletes.rs`
11. `crates/vane-sync/src/fsops.rs`
12. `crates/vane-db/src/repos/events.rs`
13. `crates/vane-server/src/app.rs`
14. `crates/vane-server/src/scheduler.rs`
15. `crates/vane-sync/src/quota.rs`

### 3.2 待查文件续审

续审段深入读取 8 个 Rust 源文件，低于 15 个文件上限；其中前六个是上一版 `REMAINING_FILES`，后两个用于核验其数据库保存实现：

1. `crates/vane-server/src/combined_auth.rs`
2. `crates/vane-db/src/credential_store.rs`
3. `crates/vane-db/src/repos/pending_deletes.rs`
4. `crates/vane-db/src/repos/media_files.rs`
5. `crates/vane-server/src/main.rs`
6. `crates/vane-server/src/admin/events.rs`
7. `crates/vane-db/src/repos/account_auth.rs`
8. `crates/vane-db/src/repos/accounts.rs`

| 复核主题 | L3 结论 |
| --- | --- |
| 双凭据授权 | 用户取消、会话过期与会话管理器 shutdown 均保护 `Saving` 状态；持久化按 `AccountEvents` → `AccountTokenRefresh` 顺序取锁。数据库保存事务以 `FOR UPDATE`、token version、事件 generation 和身份校验守卫一并保存。应用整体 shutdown 的 5 秒宽限仍可能强制 abort，但 DB 写入具有事务原子性；未发现部分凭据/Cookie 更新的新缺陷。新凭据在常规 token refresh pending 前被强制取消的问题见 `GPT-L3-05`。 |
| 凭据刷新 CAS | [PgCredentialStore::store_refreshed](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/credential_store.rs) 将加密 envelope 交给 `apply_refreshed_credentials`；其 SQL 以 `WHERE id = $1 AND token_version = $3` 做原子 CAS。未发现 L2 所留存储版本谓词疑点。 |
| 删除审批事务 | `freeze_together` 在一个事务内更新文件状态并插入 pending 项；`approve_together` 在一个事务内推进文件行版本并解决 pending 项。磁盘 unlink 仍在该事务之前，崩溃时可能保留待审数据库状态，但 unlink 对已不存在路径幂等；外部替换对象归属仍由 `GPT-L3-02` 覆盖。 |
| 文件行状态守卫 | `transition_on` 以 `row_version` 条件更新并递增版本；missing 计数也以版本、run sequence 和保护标志为条件。未发现本轮已审调用中的数据库陈旧行覆盖问题；该守卫不验证磁盘目录项身份，不能消除 `GPT-L3-02`。 |
| Proxy 健康接线 | [run_proxy](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/main.rs) 只在 `metrics_listen` 配置存在时绑定包含 `/healthz` 的 operations router；播放 `proxy_router` 绑定在单独的 `proxy_listen`。因此 `GPT-L1-02` 仍是部署依赖风险：未配置或未让负载均衡器探测 operations listener 时，过期快照本身不会从播放监听器强制摘流。实际部署未核验，不升级为无条件实现越权结论。 |
| EVENT 停用与恢复 | 管理端在 `AccountEvents` 锁下更新 enabled 状态；事件批次成员关系已持久化，禁用期间不进入账号轮询，重新启用后的周期会先 reap 已完成链接。禁用期间可延迟收尾，但未发现已证的提示丢失或旧 generation 确认新提示问题。 |

**Proxy 接线锚点**：[main.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/main.rs) :: `run_proxy`。

```rust
    if let Some(addr) = cfg.metrics_listen
        && let Err(e) = bind(addr, shutdown_rx.clone(), &mut servers, move |_| {
            operations_router.router()
```

```rust
        if let Err(e) = bind(addr, shutdown_rx.clone(), &mut servers, move |port| {
            proxy.proxy_router(port)
```

### 3.3 验证与限制

- 总计跨两个续审切片深入读取 23 个不同 Rust 源文件；首轮 15 个、续审 8 个，各切片均不超过 15 个。
- 上一版列出的六个 `REMAINING_FILES` 已全部读取；额外读取 `account_auth.rs` 与 `accounts.rs` 核验数据库事务和 token CAS 实现。当前没有待查文件清单。
- 问题以源码调用路径、事务边界及符号锚点静态复核为依据；未运行单元/集成测试、并发故障注入、真实 PostgreSQL、网盘调用或部署探测。
- 隔离限制无法通过续审撤销：首轮曾误读共享 L0 静态扫描中的 `CODEX-L1-04` 摘要引用，但没有打开其他厂商目录中的报告。此限制继续写入状态，不作为共识投票依据。

STATUS: COMPLETE
ISOLATION: LIMITED
