# Codex / GPT 审计汇总裁决与修复路线图

> 适用范围：本文汇总历史审计及修复批次；原报告的源码行号和模块建议对应当时快照。旧六 Crate 约束不适用于本轮重设计，当前方案与进度见[重设计方案](../roadmap.md#已确认的需求)和[项目状态](../status.md)。AUD-14 已有[离线容量基线](../validation/capacity-baseline.md)，全量物化抗干扰与目标 NAS 仍未通过，保持 DEFERRED；不构成新架构审计。

STATUS: PHASE2_COMPLETE / 15_DONE / 0_PENDING_VERIFY / 0_TODO / 1_DEFERRED

- 重新裁决日期：2026-12-05，Asia/Shanghai。
- 重新裁决时核验基线：`main` @ `5a90a17b95a12ec3df85d43aee5a5e06fbacf286`，`0.4.0-dev`，包含既有未提交工作树。原始报告大多记录 `1149771`；GPT L2 在修复并行进行时读取过变化中的工作树，GPT L3 未重新确认 HEAD，因此不得把所有报告当作同一提交的快照。
- 输入：Codex 与 GPT 各自 L1–L3 六份报告、[既有修复日志](04-fix-log.md)、实际提交、当前源码、既有测试实现与原始结果。重新裁决步骤只改审计文档；随后用户明确要求提交既有工作并继续修复，后续批次见 [修复日志](04-fix-log.md)。未执行 closeout。
- 依据：[项目规范](../../AGENTS.md)、[架构契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md)、[数据库契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md)、[裁决规范](../../.agents/skills/layered-audit/references/arbitrator.md)。
- 保留原有 `AUD-01` 至 `AUD-09`，新增项从 `AUD-10` 起编号，既有修复提交的对应关系不变。本文 Phase 1/2/3 均为审计修复批次，与已封板的产品阶段无关，也不自动扩充产品路线。

## 1. 覆盖度、计数与独立性

| 报告来源 | 输入 | L1 编号 | L2 编号 | L3 编号 | 编号合计 | 来源内独立根因 | 整项误报剔除 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| codex | [宏观](codex/01-macro.md)、[链路](codex/02-flows.md)、[实现](codex/03-impl.md) | 4 | 3 | 2 | 9 | 9 | 0 |
| gpt | [宏观](gpt/01-macro.md)、[链路](gpt/02-flows.md)、[实现](gpt/03-impl.md) | 5 | 3 | 5 | 13 | 9 | 0 |

**22 个原始编号，来源内去掉 4 次重复补证，再合并 2 个跨来源重合根因，得到 16 项：历史定级 P0 0、P1 6、P2 10。** GPT L3 的开头称“五项中三项属于既有根因”，但逐项映射实际有四项重复：L3-02→L2-01、L3-03→L2-02、L3-04→L2-03、L3-05→L1-01；仅 L3-01 是新增根因。本次按明确映射计数，不改写原始报告。

| 当前处置状态 | P1 | P2 | 合计 | 含义 |
| --- | ---: | ---: | ---: | --- |
| DONE | 6 | 9 | 15 | 除 AUD-14 外均已修复并完成各项验证；实际恢复和运行角色演练已补齐 |
| PENDING_VERIFY | 0 | 0 | 0 | 无遗留待验证项 |
| TODO | 0 | 0 | 0 | 已授权的明确修复均完成 |
| DEFERRED | 0 | 1 | 1 | AUD-14，已声明的容量限制，等待测量驱动的治理 |
| 合计 | 6 | 10 | 16 | 已修复项保留发现时的严重度用于追溯 |

因此，**当前只剩 AUD-14 一项 P2 容量治理保持 DEFERRED，等待目标 NAS 和规模测量。** 历史六项 P1 均有修复及回归证据；这不代表 NAS 真机、生产部署或完整发布验收已完成，也未执行 closeout。

独立性采用保守口径：

- `codex` / `gpt` 是两组报告的目录标识，没有证明来自两家不同模型厂商；不据名称宣称严格的“跨厂商独立共识”。AUD-04 在两份原始 L1 中独立出现，记为 **[报告共识]**，有源码复核支持并优先处理；该标签仅表示报告来源一致。
- AUD-03 的两组报告重合于新凭据的所有权/恢复，但 Codex 着重可取消 future，GPT L1 着重内存 pending 后进程退出。GPT L3-05 的取消补证已披露隔离受限，不增加独立票。
- GPT L2 的 H2 曾接触其他审计搜索片段，GPT L2-03/L3-04 保留 `ISOLATION_LIMITED`。GPT L3 还披露误读共享 L0 的 Codex 摘要；本轮直接核验其源码，标为 [已核实]，不因续审而恢复独立共识资格。
- 未查范围仍包括完整前端、全部预热端点、真实网盘分页、NAS 长稳、完整停机交错和依赖漏洞。定向读取文件数不能跨阶段相加后声称全仓覆盖。

## 2. 架构健康度与优先风险

**现有六 Crate 边界、事务外网络、文件操作锁租约和领域还原基础可以保留；风险集中于扫描提交、当前文件归属、凭据副作用及授权新鲜度，适合定点修复。**

没有足够证据列出三个严格的跨厂商共识风险。原先三个最高优先风险组的最新结果为：

1. **AUD-04 已修复：core 按当前实例绑定复核取链。** version=2 请求携带实例身份，取链前后均查当前启用状态与绑定；隔离 PG＋真实 HTTP 验证旧快照、缓存、在途撤权和重建失败。
2. **AUD-11 已修复：当前对象强指纹保护。** 更新、移动、自动删和审批删保留不符对象；59 项隔离 PG 回归通过。检查与 syscall 间外部写者竞态边界已写入契约。
3. **AUD-03 已修复：刷新独立托管，首次数据库写入前加密 fsync，启动重放。** 取消、独立子进程退出、真实 PG 写超时及恢复均有回归；上游响应丢失、fsync 前强杀和磁盘损坏仍为明确边界。

**AUD-10 的页提交检查点已修复并通过双 worker PG 中断回归。** AUD-02/05 的快照应用确认、AUD-04 的当前授权校验已分别验证；实际 pg_restore 回退、91 秒健康失效与 proxy 子进程重启演练也已完成。

## 3. 裁决总表

| 合并ID | 原始编号 | 共识状态 | 最终级别 | 根因摘要 | 符号锚点 | 当前状态 / 建议阶段 |
| --- | --- | --- | --- | --- | --- | --- |
| AUD-01 | CODEX-L3-02 | [已核实] 修复核对 | P1 | 不完整 SHA1 搜索曾作为远端不存在的证据 | `crates/vane-sync/src/approval.rs :: recheck_once`；`crates/vane-drivers/src/open115/api.rs :: search_by_sha1` | DONE / Phase 1 已执行 |
| AUD-02 | CODEX-L1-02 | [已核实] 修复核对 | P1 | 拒绝安装快照后曾提交 ETag 和健康 | `crates/vane-server/src/sidecar.rs :: SnapshotSync::poll_inner` | DONE / 实际数据库恢复、91 秒失效和 proxy 子进程重启通过 |
| AUD-03 | CODEX-L2-01、GPT-L1-01、GPT-L3-05 | [已核实] 重合但不加独立票 | P1 | 新凭据缺少贯穿取消及退出恢复的可靠交接 | `crates/vane-server/src/token.rs :: TokenOrchestrator::persist`；`crates/vane-server/src/app.rs :: App::shutdown` | DONE / Phase 2；受管理刷新、首次 CAS 前加密 fsync、重启 CAS 重放及真实 PG 故障回归 |
| AUD-04 | CODEX-L1-01、GPT-L1-02 | [报告共识] 源码已核实 | P1 | core 不按当前实例授权收窄旧快照提交的任务集 | `crates/vane-server/src/sidecar.rs :: ResolveWire / resolve`；`crates/vane-db/src/repos/media_files.rs :: RESOLVE_AUTHORIZED_SQL` | DONE / Phase 2 |
| AUD-05 | CODEX-L3-01 | [已核实] 修复核对 | P2 | bootstrap 曾把首份修订丢成 0 | `crates/vane-server/src/sidecar.rs :: SnapshotSync::bootstrap_inner`；`crates/vane-proxy/src/lib.rs :: ProxyState::new_versioned` | DONE / Phase 1 已执行 |
| AUD-06 | CODEX-L2-02 | [已核实] 修复核对 | P2 | DB 读取故障曾被当作业务失效关闭审批 | `crates/vane-sync/src/approval.rs :: revalidate / SyncEngine::approve_locked` | DONE / Phase 1 已执行 |
| AUD-07 | CODEX-L2-03 | [已核实] 源码＋SQL | P2 | PATCH 从旧实体补齐字段并全行覆盖并发写入 | `crates/vane-server/src/admin/servers.rs :: server_patch`；`crates/vane-db/src/repos/media_servers.rs :: update` | DONE / Phase 2；行锁事务合并，3 组真实 PG 交错通过 |
| AUD-08 | CODEX-L1-03 | [已核实] 源码＋既有局部探针 | P2 | 排空未关闭准入，也未等待所有生产者 | `crates/vane-server/src/app.rs :: RunRegistry::spawn / drain`；`crates/vane-server/src/main.rs :: run` | DONE / Phase 2；关闭准入、汇合生产者、清理预约、共享截止时间，PG 停机 5 passed |
| AUD-09 | CODEX-L1-04 | [已核实] 源码＋既有序列化探针 | P2 | 每实例重复全任务根，合法配置可超过传输上限 | `crates/vane-server/src/sidecar.rs :: Snapshot::capture / read_json` | DONE / Phase 2；快照 v2 顶层共享根，两端统一容量，40×1000 实际 HTTP 通过 |
| AUD-10 | GPT-L3-01 | [已核实] 源码链路；隔离受限不加票 | P1 | 全局游标先推进，跨 worker 的 staging 提交未同步 | `crates/vane-sync/src/pipeline.rs :: bfs_worker`；`crates/vane-db/src/repos/sync_runs.rs :: commit_page` | DONE / Phase 1 后续已执行 |
| AUD-11 | GPT-L2-01、GPT-L3-02 | [已核实] 源码链路 | P1 | 外部替换后仍按历史登记路径更新、移动或删除 | `crates/vane-sync/src/materialize.rs :: ensure_owned_content / move_row`；`crates/vane-sync/src/deletes.rs :: unlink_registered`；`crates/vane-sync/src/materialize.rs :: unlink_owned` | DONE / Phase 2 |
| AUD-12 | GPT-L2-02、GPT-L3-03 | [已核实] 源码链路 | P2 | 审批复核提前报告成功，真实 429 不反馈共享冷却 | `crates/vane-sync/src/approval.rs :: RecheckCtx::acquire / remote_state`；`crates/vane-sync/src/quota.rs :: QuotaGovernor::on_success` | DONE / Phase 1 后续已执行 |
| AUD-13 | GPT-L2-03、GPT-L3-04 | [已核实] ISOLATION_LIMITED | P2 | pending 凭据被拒时，只凭 token 不同误用数据库旧值 | `crates/vane-server/src/token.rs :: TokenOrchestrator::refresh_rejected / try_persist_pending` | DONE / Phase 1 后续已执行 |
| AUD-14 | GPT-L1-03 | [已核实] 已知容量限制 | P2 | 部分运行仍加载全任务路径，FULL/staging 线性驻留 | `crates/vane-sync/src/materialize.rs :: run`；`crates/vane-db/src/repos/media_files.rs :: live_local_paths` | DEFERRED / Phase 3 测量后定界 |
| AUD-15 | GPT-L1-04 | [已核实] 配置＋真实权限与恢复演练 | P2 | 默认应用身份复用 PostgreSQL 初始化身份 | `docker-compose.yml :: services.vane / services.migrate`；`crates/vane-db/src/pool.rs :: migrate / provision_runtime` | DONE / 独立运行身份，PG 新旧结构及实际 Compose 新旧卷/备份恢复通过 |
| AUD-16 | GPT-L1-05 | [已核实] 配置；实际连接待查 | P2 | 原始密码直接插入 URI，结构分隔符改变连接串 | `docker-compose.yml :: services.vane.environment.VANE_DATABASE_URL`；`deploy/fnos/init.sh :: 凭据生成段` | DONE / Phase 1 后续已执行 |

根因边界：AUD-02 与 AUD-05 是轮询确认和首次安装两个缺陷；AUD-01、AUD-06、AUD-12 分别是搜索完整性、DB 错误分类、配额反馈，不能因共用审批文件就一并关闭。AUD-10 的扫描证据与 AUD-11 的磁盘归属也相互独立。AUD-13 是存活进程中的凭据选错，不能并入 AUD-03 后仅靠防取消解决。

## 4. Codex 已修复四项的重新裁决核对（历史基线）

重新裁决当时，四个提交均在 HEAD 祖先链中，相关源码及直接回归测试从 `20e71fd` 到当时工作树无差异；该步骤没有重跑 Cargo 或连接数据库。后续批次进一步修改审批/Token 等代码，已实际重跑门禁及定向 PG 回归，结果见 §9 与修复日志。

| 项目 | 修复提交 | 本轮源码核验 | 既有执行证据 | 保留限制 |
| --- | --- | --- | --- | --- |
| AUD-01 | `725761c` | 原始满页或转换丢行判不完整；只有 complete 才可判 Missing；不足证据保留 PENDING | [搜索 Mock 4 项](verification/aud-01-targeted.txt)、[审批 PG 最终 3 项](verification/aud-01-pg.txt)，后续 [PG 4 项](verification/aud-06-targeted.txt) 再覆盖 | 实现保守拒绝，没有自动搜索翻页；没有重做真实网盘协议实测 |
| AUD-02 | `c3f8a58` | 条件请求至安装确认串行；拒绝低修订不推进 ETag/健康；304 必须对应已应用 ETag | [同步与计数回归](verification/aud-02-targeted.txt)、[组合快照 4 项](verification/aud-05-targeted.txt) | **真实 core 数据库回退、90 秒不健康、摘流/重启恢复演练仍缺，保留 PENDING_VERIFY** |
| AUD-05 | `b544fd3` | bootstrap 直接读取真实 revision，以 new_versioned 初始化后才发布健康与状态 | [首次 100→304→80 拒绝→101 接受](verification/aud-05-targeted.txt) | 不等于实现自动恢复世代切换 |
| AUD-06 | `20e71fd` | Database 错误传播；仅 Stale 关闭审批；两处查询均保持类型化错误 | [隔离 PG 四项](verification/aud-06-targeted.txt)，测试涵盖读超时后写可用及领域还原失败 | 不等于所有删除/审批边界均已修复，AUD-11/12 仍存在 |

当前源码特征锚点：

`crates/vane-drivers/src/open115/api.rs :: search_by_sha1`：

```rust
    let complete = (raw_len as u64) < limit && entries.len() == raw_len;
    Ok(SearchResult { entries, complete })
```

`crates/vane-sync/src/approval.rs :: recheck_once`：

```rust
            } else if hits.complete {
                Ok(Remote::Missing)
```

`crates/vane-server/src/sidecar.rs :: SnapshotSync::poll_inner`：

```rust
        if !self.proxy.set_snapshot_versioned(cfg, table, revision) {
            return Err(SidecarError);
```

`crates/vane-server/src/sidecar.rs :: SnapshotSync::bootstrap_inner`：

```rust
        let (revision, cfg, table) = snapshot.checked_with_revision().map_err(|_| SidecarError)?;
        let proxy = Arc::new(
```

`crates/vane-sync/src/approval.rs :: SyncEngine::approve_locked`：

```rust
                Err(RevalidationError::Database(error)) => return Err(error.into()),
                Err(RevalidationError::Stale(reason)) => {
```

既有最终默认测试日志为 **367 passed / 184 ignored / 0 failed**，另有隔离 PG 审批 **4 passed**，与修复日志一致；本轮从原始结果重新汇总了计数。`aud-01-pg.txt` 同时保留第一次无效测试 file_id 导致的失败及修正后的 3 passed，不能只看文件前半部判定最终修复失败，也不能删除失败历史。旧 Codex 六个缺陷探针通过表示曾观察到缺陷，不能作为修复后继续通过的验收标准。

## 5. 重新裁决时未关闭项的历史源码证据

以下源码片段和缺证描述保留重新裁决时状态，不能当作当前代码；最新状态以第 3 节和[修复日志](04-fix-log.md)为准。AUD-03/04/07/08/09/11/15 的后续修复、提交和实际证据已补齐，AUD-14 继续保留测量前提。

### AUD-03：刷新后唯一凭据副本的生命周期与恢复

`crates/vane-server/src/token.rs :: TokenOrchestrator::persist`：

```rust
                .store_refreshed(account_id, expected_version, &fresh)
                .await
```

```rust
                    if attempt >= self.cfg.persist_attempts {
                        self.pending
```

**保留 P1，分两项验收而只计一个根因。** A：首次 CAS/退避期间尚未登记 pending，所属任务被强制 abort 可丢失 fresh；Codex 已有编排器＋registry 的阻塞 Mock 探针。B：重试耗尽后 pending 仍仅在内存，持续写库失败叠加进程退出无法重建新凭据；这是 GPT L1 指出的已公开恢复缺口，本轮源码确认，没有重启故障实测。

`App::shutdown` 排空任务后刷新配额、关池，没有独立的持久凭据恢复记录。只提前填充 pending 或关闭 registry 准入不能同时解决 A/B；修复取消窗口后若仍不提供进程外恢复，B 必须继续开放或经过明确的风险接受，不能直接把 AUD-03 改为 DONE。普通请求超时和普通停止同步并非这里已证的强制取消入口。“上游已轮换但响应尚未收到”仍是独立的跨系统不可原子窗口，不承诺完全消除。

### AUD-04：撤权不能无限依赖旧节点主动更新

`crates/vane-server/src/sidecar.rs :: ResolveWire`：

```rust
    play_key: String,
    allowed_tasks: Option<Vec<uuid::Uuid>>,
```

`crates/vane-db/src/repos/media_files.rs :: RESOLVE_SCOPED_SQL`：

```rust
         FROM media_files
         WHERE driver_kind = $1 AND play_key = $2 AND status = 'ACTIVE' AND task_id = ANY($3::uuid[])
```

**分歧裁决：采用 Codex P1，保留 GPT 给出的全部触发限制。** 用户仍通过媒体鉴权、文件与账号仍 ACTIVE、Vane 解绑/停用已提交、snapshot 持续失败但 resolve 可达、旧 proxy 仍接收流量时，core 无实例身份/当前绑定核对，也未在请求路径执行过期租约。现有文档允许保留最后有效路由并依赖外部摘流，说明它不是无条件匿名越权；但授权边界不应因可观测健康而被视作已强制收敛，未配置或未执行摘流的支持部署没有应用内最大失效期限。

已有边界 Mock 只证明 claimed tasks 被传给 resolver，不是完整生产越权复现。修复需在真实 resolver＋隔离 PG 下验证；不把已经发出的 CDN URL 自然有效期纳入本项。

### AUD-07：PATCH 合并不能使用未锁定的旧实体

`crates/vane-server/src/admin/servers.rs :: server_patch`：

```rust
    media_servers::update(&state.app.pool, &updated, &state.app.key).await?;
    reload_after_save(&state.app).await?;
```

`crates/vane-db/src/repos/media_servers.rs :: update`：

```rust
                                 updated_at = NOW()
         WHERE id = $1",
```

仍先读旧实体，再补齐未提供字段、全字段 UPDATE，无 CAS/读锁事务。并发停用与改名可以恢复旧 enabled；普通 UPDATE 自身持行锁不保护前面的读取合并。保留 P2；无新的 PG 并发实测。

### AUD-08：排空之前需要关闭工作准入

`crates/vane-server/src/app.rs :: RunRegistry::spawn`：

```rust
        self.active.fetch_add(1, Ordering::SeqCst);
        let guard = ActiveGuard(Arc::clone(&self.active));
```

`crates/vane-server/src/scheduler.rs :: Scheduler::spawn`：

```rust
                    _ = tokio::time::sleep(scheduler.cfg.tick) => scheduler.tick().await,
                    _ = shutdown.changed() => break,
```

main 未保存 scheduler handle，tick 已进入后的 DB 等待和派发未与退出汇合；drain 仅取走当时 handles，spawn 无关闭位。既有局部探针证明 drain 后仍可执行新任务，完整生产者交错尚未注入。保留 P2；没有据此认定文件锁失效或已损坏磁盘。

### AUD-09：合法快照的组合容量超过接收上限

`crates/vane-server/src/app.rs :: load_server_snapshot`：

```rust
            task_roots: Arc::clone(&task_roots),
            path_prefix_map: Arc::from(server.path_prefix_map().to_vec()),
```

`crates/vane-server/src/sidecar.rs :: read_json`：

```rust
    while let Some(chunk) = response.chunk().await.map_err(|_| SidecarError)? {
        if bytes.len() + chunk.len() > BODY_LIMIT {
```

capture 对每实例复制全任务根，内存 Arc 的共享不会延续到 JSON。既有生产类型探针为 40 实例×1000 根、每实例仅授权一个任务，领域校验通过但序列化 2,491,619 bytes，超过 2,097,152 bytes。当前相应数据形状仍在。保留 P2；没有实测当前 NAS 已达该规模。全任务根负责消歧，不得直接删成仅授权根，也不应取消接收上限。

### AUD-10：全局检查点包含尚未提交的页

**2026-12-05 修复更新：DONE。** 页事务与共享状态发布已串行，双 worker 中断/SQL 失败/过滤空页及 FULL 零误缺失回归通过，详见 [修复日志](04-fix-log.md)。以下保留发现时证据。

`crates/vane-sync/src/pipeline.rs :: bfs_worker`：

```rust
                    s.advance(worker, next_offset, queued);
                    s.snapshot()
```

`crates/vane-db/src/repos/sync_runs.rs :: commit_page`：

```rust
    stage_items(&mut tx, run_id, items).await?;
    sqlx::query("UPDATE sync_runs SET bfs_checkpoint = $2 WHERE id = $1")
```

**单来源 P1 已直接核实。** state 锁在 commit_page 前释放，页事务没有跨 worker 提交屏障；B 的快照可包含 A 已推进而尚未入库的游标。若 B 的页和快照先提交、A 未提交时进程退出，恢复可能跳过 A 页。`path_trigger::run` 对仍匹配的目标返回 `ctx.bfs(Some(cp))`，不会无条件清空并重扫，不能用恢复时路径核验排除本项。

触发需至少两个实际活动 worker，例如从含多个待扫目录/游标的检查点恢复；仅设置并发上限不等于每次从单根启动都实际并发。若恢复后的 FULL 无失败计数，可将漏页文件计入缺失；最终删除仍受宽限、预算及审批条件限制，不宣称每次崩溃立即误删。本轮为控制流和事务证据，未做双 worker＋PG 崩溃注入。

### AUD-11：历史登记不证明当前对象仍属 Vane

`crates/vane-sync/src/materialize.rs :: ensure_owned_content`：

```rust
        .is_some()
        .then(|| row_fingerprint(ctx, row))
```

上述条件来自 `ctx.repair`；普通更新没有同样的旧内容校验。该函数后续执行：

```rust
            drop(tmp);
            if let Err(error) = fsops::rename_replace(&dir, &tmp_name, &name) {
```

`crates/vane-sync/src/deletes.rs :: unlink_registered` 与 `crates/vane-sync/src/approval.rs :: unlink_with` 均使用：

```rust
            match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => fsops::unlink_file(&dir, &name)?,
```

`crates/vane-sync/src/materialize.rs :: move_row`：

```rust
            match fsops::rename_noreplace_between(&from_dir, &from_name, &to_dir, &to_name) {
                Ok(()) => Ok(MoveFsOutcome::Moved { swept }),
```

**单来源 P1 已直接核实，保留为文件归属保护缺口。** 用户/媒体工具替换了原受管对象但 DB 行不变时，更新可覆盖、删除可 unlink、移动可移走当前对象。dirfd/NOFOLLOW、目标 NOREPLACE、row_version 和任务锁各有保护作用，但不证明当前源内容仍是 Vane 所有。

现有 architecture §6.4 按登记路径定义归属，因此不能称它已经违反一个不存在的“所有外部改写自动退出托管”接口契约；项目“非托管文件不得覆盖/删除”的原则与共享目录的实际用法要求先明确替换/改写语义，再统一保护。仅查一次 stat/hash 不能声称抵御恶意并发替换。未登记邻居文件不在本项路径中，没有执行真实破坏性复现。

### AUD-12：真实请求结果才是配额反馈

**2026-12-05 修复更新：DONE。** 搜索/分页/鉴权重放按真实结果反馈，429 持久冷却及本地拒绝回归通过，详见 [修复日志](04-fix-log.md)。以下保留发现时证据。

`crates/vane-sync/src/approval.rs :: RecheckCtx::acquire`：

```rust
        self.governor
            .on_success(self.account_id, crate::Domain::Sync);
```

`crates/vane-sync/src/quota.rs :: Breaker::on_success`：

```rust
            self.state = BreakerState::Closed;
            self.open_until = None;
```

仍在驱动调用之前报告成功；审批错误路径仅中止复核/处理重授权，未将真实 429 通知共享 governor 并持久化 Sync 冷却。P2 保留，半开探测可能被提前关闭；未验证的条目仍保持待审，不把它夸大为远端错误后直接删盘。AUD-01/06 的修复不覆盖这条反馈链。

### AUD-13：pending 恢复不能只比较 token 字符串

**2026-12-05 修复更新：DONE。** pending 与存储版本在账号锁内协调，拒绝旧凭据回退，失败持久化/CAS 赢家/读失败/并发回归通过，详见 [修复日志](04-fix-log.md)。以下保留发现时证据。

`crates/vane-server/src/token.rs :: TokenOrchestrator::refresh_rejected`：

```rust
        if stored.credentials.access_token().expose() != rejected.access_token().expose() {
            return Ok(stored.credentials);
```

数据库可读但写入持续失败，B 在 pending、数据库仍为 A，B 随后被上游拒绝时，此入口在检查 pending 前返回不同的 A，把较旧凭据当作赢家。正常加载和锁内刷新会优先处理 pending，但该提前返回绕过了它们。P2 保留；pending 没有被删除，不能描述成永久凭据丢失。隔离限制不影响源码事实，但不产生独立共识票。

### AUD-14：容量治理应由完整测量驱动

2026-12-08 补充：[离线目标规模证据](../validation/capacity-baseline.md#本轮结果)已覆盖 30 万文件物化及两个/四个 proxy。core 采样 RSS 峰值 303.08 MiB，功能场景通过但全量物化播放抗干扰失败；线性驻留、NAS 与统一容器预算仍未解决。用户明确开发阶段暂缓性能调优，本项保持 DEFERRED。以下保留原裁决依据。

`crates/vane-sync/src/materialize.rs :: run`：

```rust
    let staged = sync_runs::staged_items(pool, ctx.run_id).await?;
    let staged_ids: HashSet<&str> = staged.iter().map(|i| i.file_id.as_str()).collect();
```

```rust
        for rel in media_files::live_local_paths(pool, ctx.task.id()).await? {
            reserve(&rel);
```

确认全量/staging 和部分运行全任务路径集合仍线性驻留。Codex 将其列为已知限制，GPT 给出 P2：两者实现判断一致，区别是是否计为正式治理项。本轮保留 P2、状态 DEFERRED，连接 [现有容量验证](../history/validation/validation-0.4.md)，不称新增回归或已证 OOM。索引微基准不能代替同步 RSS、并发和目标 NAS 测量。

### AUD-15：默认数据库身份需要最小权限治理

**2026-12-05 修复更新：DONE。** Compose 常驻运行只取得 vane_runtime 独立密码，迁移与维护使用原身份；旧卷不重建、不改原密码。真实 PG 验证新库/旧结构升级、异常迁移历史与锁释放、禁止 DDL/读服务器文件、DML/锁/配额收尾和恢复。实际隔离 Compose 验证新卷启动、backup.py、命名卷重建与 pg_restore 后启动；详情见[修复日志](04-fix-log.md)。以下保留发现时证据。

`docker-compose.yml :: services.postgres.environment`：

```yaml
      POSTGRES_USER: ${VANE_PG_USER:-vane}
      POSTGRES_PASSWORD: ${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}
```

应用连接复用同一用户名，fnOS 同样复用 `vane`。按 GPT L1 引用的官方 PostgreSQL 镜像初始化契约，新空卷的 POSTGRES_USER 为超级用户；本轮确认配置复用事实，没有连接实际实例检查是否已人工降权，也未取得新的在线正文作为额外证据。保留 P2 部署治理，不认定存在 SQL 注入或容器逃逸。拆分身份必须兼顾启动迁移、备份恢复和旧卷升级，不能直接撤权破坏正常运维。

### AUD-16：密码原值与 URI 编码必须分开

**2026-12-05 修复更新：DONE。** 两份 Compose 使用 PGPASSWORD 独立传原始密码；真实 SQLx 正反例、隔离新卷及旧卷复用连接、Compose 渲染通过。fnOS 初始化在临时 Linux 环境验证（ARM 主机模拟 Intel 架构检查），详见 [修复日志](04-fix-log.md)。以下保留发现时证据。

`docker-compose.yml :: services.vane.environment`：

```yaml
      VANE_DATABASE_URL: postgres://${VANE_PG_USER:-vane}:${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}@postgres:5432/${VANE_PG_DB:-vane}
      VANE_ADMIN_TOKEN: ${VANE_ADMIN_TOKEN:?set VANE_ADMIN_TOKEN in .env}
```

原始密码同时作为 POSTGRES_PASSWORD 与 URI userinfo；含 `#`、`/`、`?` 等结构分隔符的手工密码可能改变 URI 结构。保留 P2；既有合成解析检查不等于 SQLx 连接验收，不把所有 `%` 都说成必定失败。

本轮补充收窄 fnOS 范围：`deploy/fnos/init.sh :: 凭据生成段`：

```sh
umask 077
vane_pg_password=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
```

正常引导生成 64 位十六进制密码，避开上述字符；fnOS 只在手动改密码等偏离生成流程时存在同类风险。不能将其报告为默认 fnOS 安装必现故障；也不能把同一共享变量改为百分号编码文本，因为数据库端会把该文本当作实际密码。

## 6. 误报剔除与分歧处理

**整项误报剔除为 0；不把已修复、重复补证或已知限制计为误报。** 收窄如下：

| 不采纳的解释 | 裁决 |
| --- | --- |
| 四项 Codex 修复仍全部待修 | AUD-01/05/06 DONE，AUD-02 仅待真实恢复演练；旧报告保留历史发现 |
| GPT L3 新增五个根因 | 只有检查点问题新增，另外四个编号映射到既有根因 |
| 两个目录等于两家独立厂商，隔离受限报告可加票 | 来源与厂商身份分开；只标明报告共识，隔离受限不加独立票 |
| 普通页面超时/停止同步必然丢 Token | 普通路径有保护，保留已证强制 abort 与持续写故障叠加退出条件 |
| 健康 503 已完成撤权 / sidecar 可匿名越权 | 健康不是请求准入；独立 Bearer、媒体鉴权和 ACTIVE 检查仍在 |
| 单页事务足以证明多 worker 检查点安全 | 单页原子性不保证其他页已提交，须核对跨 worker 顺序 |
| 登记路径下任意内容一定归 Vane / 所有未登记文件都会被删 | 两者均超出证据；保留外部替换后的归属保护缺口 |
| fnOS 默认生成密码必定无法连接 | 生成器使用十六进制；问题限于含结构字符的手工密码 |
| 已知线性内存等于已证 OOM | 保留容量治理，测量前不发明文件数阈值 |
| 代码测试全绿等于生产恢复完成 | AUD-02 演练尚缺；旧缺陷探针通过也不代表修复通过 |

## 7. 渐进式修复路线图

重新裁决后，用户授权先提交既有工作，再连续执行 Phase 1。已完成项以 DONE 与修复日志为准；Phase 2/3 保留排期。各项按根因原子提交、同步正式 docs；禁止整树回滚用户改动。

### Phase 1：既有修复验收与后续局部止血

历史已执行顺序为 AUD-01→AUD-02→AUD-05→AUD-06；三个 DONE 不重新入队。后续执行顺序为 AUD-10→AUD-12→AUD-13→AUD-16，AUD-02 演练单独完成。AUD-11/04/03 的 P1 不能因需要 Phase 2 设计就被无限延后。

| 项目 | 改动范围 | 验证类型 | 前置依赖 | 验收指标 | 回滚方案 |
| --- | --- | --- | --- | --- | --- |
| AUD-01 DONE | 已修改搜索结果契约、驱动、审批及 architecture/database | auto-test | 无 | 满页/坏行未命中保持 PENDING；命中取消删除；完整缺失才执行；既有证据见 §4 | 回退前暂停无法完整复核的审批；不得以跳过复核代偿 |
| AUD-02 DONE | 现有快照应用确认；恢复演练记录及运维说明已补齐 | auto-test＋真实隔离恢复 | AUD-05 已完成，成组部署 | pg_dump/pg_restore 实际回退修订 3→2；真实等待 91 秒，90 次轮询 ETag 不变、healthz 503；停止测试节点再启动后健康 200，恢复 Host 路由通过 | 旧节点继续摘流，core/proxy 协调恢复；不放开单调检查 |
| AUD-05 DONE | 已修改 bootstrap/new_versioned 及首次安装契约 | auto-test | AUD-02 组合回归 | 首次 revision 即真实值；100→304→80 不回退，101 可前进；证据见 §4 | 与快照变更成组回退并重启，核对首份配置后放流 |
| AUD-06 DONE | 已修改错误分类、审批 PG 回归及 database | auto-test | 无语义依赖，历史顺序在 AUD-01 后 | 两处读取故障后同一审批、文件、冻结状态保留，恢复后可重试；业务 stale 仍可关闭 | 回退前暂停受影响审批；异常状态用受支持重扫/审批收敛，禁止批量直接改状态 |
| AUD-10 DONE | bfs_worker、BfsState、页提交协调与恢复契约；网络仍在事务外 | auto-test | 无；先固定双 worker 交错 | A 推进后暂停、B 尝试提交、崩溃/续扫，检查点不越过未入库 A；反向提交不丢页；含过滤页、失败提交与 FULL 零误缺失/删除回归；PG 测试 ignore | 回退前停止相关扫描；受影响断点按明确重扫流程重建，不继续信任可能超前的 checkpoint |
| AUD-12 DONE | 审批复核结果反馈与现有 Sync 冷却入口，同步配额契约 | auto-test | 保持 AUD-01/06 的待审语义 | 真成功才 on_success；真实 429 反馈且持久冷却；半开、鉴权重放后 429、本地配额拒绝分别覆盖，未验证项不删盘 | 回退前暂停受影响远端审批；保留已有冷却，不清状态以强行重试 |
| AUD-13 DONE | refresh_rejected 与 pending/版本事实源、账号互斥，更新 Token 契约 | auto-test | 无硬依赖；与 AUD-03 协调接口 | Mock 构造 DB 可读写失败、pending B 被拒；不得返回旧 A；覆盖 CAS 赢家、重新授权、读失败及同一版本不二次错误轮换 | 停止新刷新，确认 pending 已持久化后回退；不得恢复旧凭据或丢弃缓冲 |
| AUD-16 DONE | 根 Compose 的原始密码/连接参数构造及文档；核对 fnOS 兼容 | auto-test＋manual-verify | 不依赖 AUD-15；接口需兼容旧卷 | 合成含 `#`、`/`、`?`、`%` 的密码经真实 SQLx 与隔离新卷连接；旧卷无需改实际密码；正常 fnOS 生成流程通过；日志不输出连接串 | 保留数据库原密码和数据卷；回到已验证连接配置，禁止靠删卷重置解决 |

### Phase 2：一致性、安全与部署加固

优先 AUD-11 与 AUD-04；生命周期按 AUD-08→AUD-03 完整停机验收推进。后续处理 AUD-07/09/15；协议修改集中定义兼容矩阵，保持实现提交独立。

| 项目 | 改动范围 | 验证类型 | 前置依赖 | 验收指标 | 回滚方案 |
| --- | --- | --- | --- | --- | --- |
| AUD-11 DONE | 先定义外部改写/替换的托管语义；统一普通更新、移动源、自动删、审批删的对象归属验证与冲突状态，更新 architecture/database | auto-test；NAS 文件系统 manual-verify | 无；保留 AUD-01/06 的远端/DB 保护 | 合成外部替换后四种操作均保留对象且不记虚假成功；原内容、缺失、symlink、无 SHA1 元数据、意向恢复对照；明确检查/syscall 间外部写者边界 | 停止受影响破坏性操作后回退；保留冲突证据和磁盘对象，禁止为降级自动覆盖 |
| AUD-04 DONE | resolve 携带可信实例作用域，core 按已提交绑定校验，明确 shared/strict 与旧节点行为 | auto-test＋manual-verify | AUD-02/05 代码基线已有；配合 AUD-09 协议升级 | snapshot 故障、resolve 可达，解绑/停用后在约定强制期限内拒绝新取链；含缓存命中、保存成功重载失败、空集、跨实例与在途请求；真实 resolver＋隔离 PG | core/proxy 按兼容矩阵成组回退；旧授权节点摘流重新加载，不退为 shared |
| AUD-08 DONE | registry 封闭准入，汇合 scheduler 等生产者，拒绝派发的 reservation 清理，总停机预算 | auto-test | 无；AUD-03 停机部分的前置 | close 与 spawn 互斥；生产者 DB 等待后释放也不能在 drain 后派发；暂停保留，新增预约收尾；blocking 文件锁租约不提前释放；关键凭据由 AUD-03 独立验收 | 停调度/管理派发、等待关键工作完成后回退；保留恢复记录 |
| AUD-03 DONE | 受管理刷新、账号锁/CAS、关池顺序；独立 AAD 加密记录 fsync 后 CAS，启动重放，坏记录失败关闭 | auto-test＋独立子进程退出＋真实 PG 故障 | AUD-08 已完成；沿用 AUD-13 版本语义 | A：调用方取消、首次 CAS/退避 abort 有回归；B：子进程退出后文件恢复、真实 PG 写超时后 CAS；赢家/删除/回退版本/坏密钥/篡改/权限均验证 | 停刷新、排空恢复记录后回退，保留原 data_dir/密钥；响应未收到、fsync 前强杀与存储损坏仍为明确边界 |
| AUD-07 DONE | PATCH 读改写同一行锁事务，提交后重载，更新管理 API 语义 | auto-test | 无迁移 | 并发停用/改名、换密钥/改路由保留各自变更；删除先提交返回 404；route revision 一致；隔离 PG 通过 | 无迁移直接回退并串行管理写入 |
| AUD-09 DONE | 顶层共享任务根、wire v2、双端有界序列化/接收，更新容量文档 | auto-test＋实际环回 HTTP | AUD-02/05；与 AUD-04 的兼容矩阵同步 | 40×1000 可分发；长路径/转义/2 MiB 精确及越界、旧协议验证；不截断根或破坏消歧 | 先以受支持操作降到旧格式可分发规模，再成组回退协议 |
| AUD-15 DONE | 初始化/迁移与运行身份分离，迁移历史只读验证，原密码/旧卷保留 | auto-test＋实际 PG/Compose 演练 | 已在独立容器验证权限边界 | 运行账号无超管/DDL/读服务器文件权限；新旧结构、查询、锁、备份、恢复及保留命名卷重建通过 | 保留原维护身份/密码/卷；恢复匹配版本配置，不删角色或卷，不混用历史候选与新模板 |

### Phase 3：测量驱动的容量与条件性演进

- **AUD-14 — DEFERRED。改动范围：** 先补完整同步/局部修复的 release RSS、任务规模、后台并发与 NAS 测量，再决定局部命名查询、分块输入或资源预算；同步容量契约。
  **验证类型：** `manual-verify` 测量，后续行为优化 `auto-test`。**前置依赖：** 明确目标 NAS 和规模；复用已公开限制，不以审计名义重写系统。**验收指标：** 记录峰值 RSS、时延和并发倍数，设可复验预算；保留跨范围路径占用、唯一匹配和冲突保护。**回滚方案：** 保留原算法可回退，临时按测得预算限制规模/并发，不靠遗漏路径集合降低内存。
- **EV-01 — 条件性后续，不新增正式缺陷。改动范围：** 只有明确要求 core 回退后无需协调重启自动收敛，才设计不随旧备份一起回退的恢复世代协议。
  **验证类型：** `auto-test`＋隔离恢复 `manual-verify`。**前置依赖：** AUD-02/05/04/09 与实际需求。**验收指标：** 同世代拒绝乱序，新世代受控切换，ETag/健康/授权一致，旧世代晚到响应不能覆盖。**回滚方案：** 回到已验证的协调重启，成组回退，不取消版本检查。

## 8. 重新裁决步骤的历史验证

以下记录为重新裁决当时的验证范围；后续代码修复与实际执行结果见下一节。

- 读取六份来源报告并保留全部 22 个编号；根据当前源码复核所有保留项，尤其是单来源 P1 和四项已修复问题。原始报告保持历史原貌，当前状态以本表和修复日志的最新复核段为准。
- 核对四个修复提交在 HEAD 中可达，相关生产源码/直接回归测试未在修复后改变；读取测试断言与留存结果，重算各批次 workspace 汇总。没有把留存日志称作本轮重跑，也没有重跑已不适合修复后状态的缺陷探针。
- 纯文档工作按 AGENTS.md 跳过 Cargo 命令；两份更新文档的 20 个本地链接、22 个原始编号到 16 项的唯一映射、状态/级别计数、29 处源码特征片段及空白格式均检查通过。17 个既有非审计 dirty 文件以 SHA-256 前后核对，保持不变。
- 未连接现有数据库、网盘或真实媒体目录，没有部署或执行恢复演练。AUD-10/11 的动态故障回归、AUD-03/04 的完整生产边界、AUD-02 的恢复演练仍需后续证据。
- 后续 Rust/Cargo/迁移变更须通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`；数据库测试标记 `#[ignore]` 并在隔离环境另跑，外部 HTTP 用离线 Mock。

以上历史优先项已在后续 Phase 2 完成；本批修复不构成生产发布验收。


## 9. 后续 Phase 1 实际执行结果（2026-12-05）

- 用户授权先提交已有改动、再修复；原有工作已四次提交，修复起点为干净的 `466f195`。AUD-10/12/13/16 已分别修复、验证并原子提交，详见 [修复日志](04-fix-log.md)。
- 最终 fmt、严格 workspace Clippy、workspace test 全部通过：369 passed / 189 ignored / 0 failed。另跑隔离 PG 检查点 2 项、审批 5 项、特殊密码 1 项；Token 专项 20 项、部署 Python 22 项均通过。默认忽略项不计为已执行。
- 原始 22 个编号及历史报告保留；该历史批次结束时为 7 DONE、1 PENDING_VERIFY、7 TODO、1 DEFERRED。当时 AUD-02 尚缺真实 core 回退及 proxy 恢复演练，AUD-03 的取消/退出风险没有因 AUD-13 而关闭。Phase 2 七项与 Phase 3 容量治理未进入该批。
- 已验证独立临时 Compose 新旧卷真实 SQLx 连接；fnOS 脚本的 Intel 架构检查在 ARM Docker 主机上模拟，其余初始化操作在临时文件系统执行。不连接现有数据库、网盘或真实媒体目录，不作为 NAS 真机或正式发布验收。

## 10. Phase 2 继续修复结果（2026-12-05）

- AUD-11/04/08/03/07/09/15 均独立修复提交；AUD-02 已补齐真实数据库恢复与 proxy 重启演练，提交与原始输出统一见[修复日志](04-fix-log.md)。
- 最终格式、严格 workspace Clippy 和 workspace 测试通过：385 passed / 201 ignored / 0 failed。数据库忽略项按各批独立执行，不把默认忽略计作通过；最后一项另完成真实 PG 1 项、Compose 生命周期 1 项、部署 Python 22 项和 fnOS 临时初始化验证。
- 当前 15 DONE / 0 PENDING_VERIFY / 0 TODO / 1 DEFERRED。AUD-14 缺目标 NAS、真实任务规模及 release RSS/并发测量，不能据桌面测试编造容量预算；保留现有容量限制和后续路线。未进行生产部署或推送，未删除历史报告。
