# Codex L3 实现审计

STATUS: COMPLETE (L3)

- 日期：2026-12-05，Asia/Shanghai；基线 `main` @ `1149771a746b60ab91fdc4ec07685adafc40a3b8` 加当前未提交工作树。
- 依据用户“在这个会话继续执行 l2 和 l3”的明确授权，在同一会话完成；只读取本厂商报告，没有跨厂商裁决。
- 输入：[L1](01-macro.md)、[L2](02-flows.md)、L3 检查清单、项目设计契约与源码。围绕 L2 八个目标及必要邻接共深读 14 个源码文件；COMPLETE 表示本阶段定向审计完成，不是全仓穷尽或发布验收。
- 仅新增/更新 `docs/audit/` 内的报告和独立探针；没有修复业务代码或提交。原有播放诊断等未提交改动保留。

## 1. 结论与证据分级

本阶段新增 2 个独立问题：首次快照丢失修订号（P2），删除复核把不完整搜索当作不存在（P1）。另对 L1/L2 的 7 个问题补证，沿用原编号，不重复计数。合并 L1–L3 共 9 个问题：4 个 P1、5 个 P2；未发现有本轮证据支持的 P0。

六个独立 Rust 探针均成功运行。它们断言当前缺陷/边界行为，**通过表示成功复现，不表示已修复或业务验收通过**。实际调用生产 API；存储、驱动、目录和 HTTP 服务采用合成 Mock。复现说明与边界见 [探针 README](probes/README.md)，原始输出见 [results.txt](probes/results.txt)。

| ID | 级别 | L3 结论 | 证据 |
| --- | --- | --- | --- |
| CODEX-L3-01 | P2 | 首次快照安装为修订 0，可接受比首份快照更旧的修订 | 生产 SnapshotSync + 回环 HTTP 复现 |
| CODEX-L3-02 | P1 | 单页 SHA1 搜索未命中直接进入可执行删除集合 | 源码链路确认；未运行真实网盘/PG 删除 |
| CODEX-L1-01 | P1 | core 不按当前实例/绑定收窄调用方提交的任务集合 | 实际路由边界复现；最终 resolver 为 Mock，未宣称完整越权复现 |
| CODEX-L1-02 | P1 | 拒绝修订 80 后仍保存其 ETag、刷新健康，之后 304 延续失配 | 生产 SnapshotSync/ProxyState/Health 复现 |
| CODEX-L1-03 | P2 | RunRegistry 排空完成后仍接收并执行任务 | 实际 registry 复现；完整 scheduler 停机交错未做集成注入 |
| CODEX-L1-04 | P2 | 通过领域校验的快照仍超过 2 MiB 接收上限 | 实际 Snapshot 校验和序列化：2,491,619 bytes |
| CODEX-L2-01 | P1 | RunRegistry 强制中止新 Token 的落库等待后，下次 load 再用旧凭据刷新 | 实际编排器 + registry，合成驱动和阻塞 store 复现 |
| CODEX-L2-02 | P2 | 复核读取故障会关闭有效审批，SQL 不同步解除 DELETE_FROZEN | 源码和 SQL 确认；未做 PG 故障注入 |
| CODEX-L2-03 | P2 | 实例 PATCH 的旧快照会全字段覆盖并发提交 | handler 和 SQL 确认；未做 PG 并发集成测试 |

## 2. L3 新问题

### CODEX-L3-01（P2）：首次快照安装时丢失修订号

锚点：`crates/vane-server/src/sidecar.rs :: SnapshotSync::bootstrap_inner`。

```rust
        let snapshot: Snapshot = read_json(response).await?;
        let (cfg, table) = snapshot.checked().map_err(|_| SidecarError)?;
```

锚点：`crates/vane-server/src/sidecar.rs :: Snapshot::checked`。

```rust
    pub fn checked(self) -> Result<(ProxyConfig, ServerTable), SnapshotError> {
        let (_, cfg, table) = self.checked_with_revision()?;
```

**根因。** bootstrap 使用丢弃 revision 的兼容接口，再用 `ProxyState::new` 创建修订为 0 的快照，却保存首个响应的 ETag 并标记健康。之后如果一直收到 304，内存修订一直是 0；首次后续 200 响应只与 0 比较，绕过本应覆盖首份快照的单调检查。

**复现。** `observed_bootstrap_drops_revision_and_accepts_rollback` 让真实 bootstrap 接受 wire revision 100，断言内存是 0；随后给出 revision 80 且修改 head_passthrough，poll 返回成功，内存变为 80 且策略改变。没有依赖真实凭据、PG 或人为修改生产状态。

**影响与边界。** 在 core 恢复、旧响应等导致后续快照低于首次修订的条件下，启动后的 proxy 可应用旧策略。此项与 CODEX-L1-02 同属快照生命周期，但根因和必要修复点不同：修好 poll 的接受确认仍无法恢复 bootstrap 已丢失的版本。没有证明正在运行的用户环境发生过回退。

**最小修复方向。** bootstrap 使用 `checked_with_revision`，在公开 proxy、保存 ETag 和标记健康前原子安装 cfg/table/revision。补充首次 100→304→80、首次 100→101 和正常轮询测试；与 L1-02 一起明确数据库恢复的版本世代语义。

### CODEX-L3-02（P1）：删除复核把单页 SHA1 搜索未命中当作文件不存在

锚点：`crates/vane-sync/src/approval.rs :: recheck_once`。

```rust
                .search_by_sha1(creds, sha1, task.remote_root_id(), 1000)
                .await?;
```

同函数的否定分支：

```rust
            } else {
                Remote::Missing
```

锚点：`crates/vane-drivers/src/open115/api.rs :: search_by_sha1`。

```rust
                ("limit", limit.to_string()),
                ("offset", "0".to_owned()),
```

锚点：`crates/vane-drivers/src/open115/model.rs :: SearchResponse`。

```rust
    #[serde(default)]
    pub data: Vec<SearchRow>,
```

**根因。** 驱动只读取 offset 0 的一页，返回经过 `filter_map` 的 Vec，没有分页游标或完整性标记。审批在该 Vec 中找不到目标 file_id 就判 Missing；`approve_locked` 将 Missing 加入 executable，经版本重检后 unlink，再写 APPROVED_EXECUTED。领域版本校验保护的是本地冻结记录，不能补足远端查询的覆盖范围。项目协议记录见 [架构中的列举与搜索事实](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md)：搜索存在 offset/limit，已记录 `offset + limit <= 10000`；本轮没有重新进行真实协议实测。

**可触发条件。** 已有有效 PENDING 条目，目标远端文件当前存在，但根内相同 SHA1 匹配超过第一页，目标未出现在前 1000 条。即使这一页完整返回了 1000 个合法条目，当前代码也不会继续查询或拒绝作出“不存在”结论。过滤坏行还会丢失原始页是否满页的信息。

**影响与证据边界。** 人工批准后会错误进入本地受管文件删除路径，影响 STRM/元数据及对应数据库状态；不是删除网盘原始媒体。源码可以确定“部分结果→Missing→可删除”的分支，尚未构造真实网盘的 1001 个同 hash 文件，也未执行 PG/磁盘全链路误删复现。连续两次空响应体已返回 Protocol，不属于此问题。

**最小修复方向。** 搜索接口显式返回完整/截断状态，或在编排层分页至能证明穷尽；命中目标可立即返回 Present。原始满页、不可解析条目、达到搜索上限或页数/时间预算时保持 PENDING 并报告无法完成复核。分页逐页经过配额限制，也可回落到已校验父目录的完整枚举。补充第一页满、目标第二页、达到上限、过滤坏行以及全量确认不存在的测试。

## 3. L1/L2 续审结果与修正

### Token 取消：CODEX-L2-01 已复现，收窄触发条件

锚点：`crates/vane-server/src/token.rs :: TokenOrchestrator::persist`。

```rust
                .store_refreshed(account_id, expected_version, &fresh)
                .await
```

同函数缓冲入口：

```rust
                    if attempt >= self.cfg.persist_attempts {
                        self.pending
```

探针使用实际 RunRegistry 登记 `TokenOrchestrator::load`；Mock 驱动完成一次刷新，store 在 CAS 入口发通知并阻塞。`drain(Duration::ZERO)` 中止该任务，随后解除 store 阻塞、再次 load；驱动刷新计数为 2，持久化版本仍为 1，第二次刷新被合成驱动拒绝。这样确认了 fresh 在 pending 登记前丢失，且不是靠不确定 sleep 制造竞态。Mock 的具体错误码仅用于表达旧凭据拒绝，不作为真实上游错误码复现。

实际调用链已核对：`SyncEngine::run_locked` 直接等待 CredentialSource::load，server 的 CredentialSource 实现转入同一 TokenOrchestrator；L1 已审的 `RunRegistry::drain` 会在宽限期结束时 abort。零宽限期只是把这个生产取消机制确定性地提前。长时间落库等待跨过停机宽限期具备相同中止条件。

**排除的误报：** `UpstreamCalls::execute` 的 operation_timeout 只包围业务 op，不包围 Token 刷新；同步 `call_driver` 的普通取消/页面超时也没有包围 `refresh_creds`，`execute` 明确等待 Token 轮换完成后停止。播放 fetch 已独立于单个播放请求。因此不能写成“正常页面超时或普通停止同步必然丢 Token”。

修复应给“刷新成功→CAS 落库”一个贯穿取消和停机的受管理生命周期，并持有相应账号锁；在首次可取消 await 前保存可恢复所有权。仅提前写入进程内 pending 可改善 future 丢弃，不构成跨进程重启的持久性保证。停机排空必须先完成该关键段再关闭存储。

### 审批故障分类：CODEX-L2-02 的 SQL 条件已确认

锚点：`crates/vane-db/src/repos/pending_deletes.rs :: resolve_on`。

```rust
    let n = sqlx::query("UPDATE pending_deletes SET resolution = $2, resolved_at = $3 WHERE id = $1 AND resolution = $4")
        .bind(id.as_uuid())
```

这条 SQL 只更新审批行。结合 L2 已定位的 `revalidate` 把 DbError 转成 String、`approve_locked` 对任意 Err 写 SKIPPED_STALE，若复核读失败而下一次写成功，就会终结仍有效的 PENDING，媒体行继续 DELETE_FROZEN。正常批准/驳回只从 list_pending 选取，已关闭条目不能由同一审批入口重试；后续扫描重现等其他流程可能修复，不应声称永久无法恢复。应把业务 Stale 与基础设施 Err 分开，读取故障保留 PENDING。

### PATCH 并发覆盖：CODEX-L2-03 的 SQL 条件已确认

锚点：`crates/vane-db/src/repos/media_servers.rs :: update`。

```rust
                                 updated_at = NOW()
         WHERE id = $1",
```

update 覆盖 name、kind、upstream、API key、路由、路径映射、enabled、resolver_host/CIDR 全部可变列，仅按 id 匹配，无版本条件。A/B 先读同一实体，A 停用，B 只改名称但保存旧 enabled=true，即可把 A 的停用覆盖掉。普通 UPDATE 自身持行锁不解决先前未锁定的读改写。建议使用行锁事务内读取合并、CAS 或仅更新 PATCH 明确提供字段；新增并发禁用/改名、换密钥/改路由测试。

### L1 四项的运行补证

- **CODEX-L1-01：** 实际 CoreSidecar router 当前 ServerTable 为空，携带有效合成 Sidecar Bearer 与 claimed task 的 resolve 请求仍得到 200，记录器收到未经收窄的任务集合。仅证明核心路由的信任边界；生产 resolver 的 ACTIVE/账号过滤和上游用户鉴权仍然存在。撤权失效的网络前提沿用 L1，未升级为无条件外部越权。
- **CODEX-L1-02：** bootstrap 90，后续安装 100，再收到 80。实际 active 保持 100，poll 却成功并刷新健康；下一请求携带 `If-None-Match: "80"`，304 再次保持健康。此项有确定性运行证据。
- **CODEX-L1-03：** actual registry 先 drain，再 spawn 的任务确实执行。生产者未汇合的源码证据沿用 L1；没有声称已用真实 scheduler 数据库暂停点复现整个停机竞态。
- **CODEX-L1-04：** 40 个实例、1000 个全任务根、每实例仅绑定一个任务，实际 Snapshot::checked_with_revision 成功，实际 serde_json 编码 2,491,619 bytes，大于接收端 2,097,152 bytes。此前 Python 字段模型升级为 Rust 生产类型实测；未执行大规模配置写入或 NAS 性能测试。

## 4. 已核对的保护与模式性问题

**本轮未升级为缺陷的实现。** 日志入口保留独立的实时 Bearer 校验与 no-store；远端日志通过固定消息/字段白名单、节点与事件 ID 校验，并限制容量与存活时间。播放失败诊断按筛选后的全部缓存匹配行计算汇总，随后才应用 before 游标和分页，没有把当前页条数误作总失败数。其 recent_memory 语义不等于持久化全量统计。后端读取未发现新的已证实缺陷；前端交互和浏览器回归不在本轮深读范围。

L2 已验证的会话锁取消保护、阻塞文件工作锁租约、FULL 删除门控和事务外远端复核仍成立。上述具体缺陷不否定这些现有保护，也不能把受限范围的未发现视为全局安全证明。

供后续裁决/closeout 参考的共性：

1. **把观测到结果当成已提交状态。** poll 忽略安装 bool 后推进 ETag/健康；bootstrap 丢失版本；管理 handler 没有使用 repository 更新结果区分目标已消失。状态发布应围绕同一提交事实，并核对返回值的业务含义。
2. **把“未能证明”压缩为终态。** 复核 DbError 与 Stale 共用 String；有限搜索 Vec 与穷尽不存在没有区分。涉及删除与审批的接口需要可重试错误和完整性信息。
3. **副作用的所有权短于其生命周期。** fresh Token 在可取消 future 内等待落库，registry 排空没有封闭准入；停机阶段需要明确的接单截止和关键写入完成条件。
4. **读改写缺少一致性边界。** PATCH 用旧实体补齐字段，再做全行保存；单条 UPDATE 的原子性不足以保护合并语义。

这些是已定位问题的归纳，不自动扩展为全仓每个 bool、String 或 Vec 都有问题，也不在本阶段修改 AGENTS.md。

## 5. 验证记录与读取边界

| 检查 | 本轮实际结果 | 限制 |
| --- | --- | --- |
| 独立探针 `cargo test --locked --offline` | 6 passed，0 failed；exit 0 | 测试当前行为；Mock、无真实 PG/网盘 |
| 独立探针 `cargo fmt -- --check` | exit 0 | 仅探针 crate |
| 独立探针 `cargo clippy --all-targets -- -D warnings` | exit 0；见 [输出](probes/clippy.txt) | 单独 manifest；不等于工作区所有测试目标门禁 |
| 文档与符号检查 | 6 份文档、20 个本地链接/片段锚点、28 处两行源码片段均通过；git diff --check 通过 | 只检查本厂商和共享审计产物；既有业务改动状态保留 |
| 既有 L0 扫描 | Clippy 基础扫描、TS、ESLint 无告警 | 本轮 L3 未重复；详见 [L0](../00-static-scan.md) |

初次离线解析因本地索引拒绝重新选择已撤回版本而失败；沿用仓库已有 Cargo.lock 后构建成功，没有升级依赖或把索引状态推断为漏洞。首次沙箱执行 4 个无监听探针通过、2 个 HTTP 探针因禁止绑定本地端口失败；经工具权限审查允许后离线重跑全部成功，最终结果在 results.txt。没有遗留工具审批阻塞。

本阶段深读的 14 个文件：

1. `crates/vane-server/src/sidecar.rs`
2. `crates/vane-proxy/src/lib.rs`
3. `crates/vane-server/src/token.rs`
4. `crates/vane-server/src/upstream.rs`
5. `crates/vane-sync/src/approval.rs`
6. `crates/vane-db/src/repos/media_servers.rs`
7. `crates/vane-server/src/logs.rs`
8. `crates/vane-server/src/logs/playback.rs`
9. `crates/vane-server/src/lib.rs`
10. `crates/vane-core/src/config.rs`
11. `crates/vane-drivers/src/open115/api.rs`
12. `crates/vane-drivers/src/open115/model.rs`
13. `crates/vane-db/src/repos/pending_deletes.rs`
14. `crates/vane-sync/src/pipeline.rs`

app/main/scheduler 等 L1 证据与 L2 已读片段按前阶段结果复用，未进行新的全文件深读。未运行真实数据库故障/并发注入、真实网盘分页、真实客户端或 NAS 长稳；未审完前端交互、全部依赖漏洞、全部预热端点。没有执行整个工作区的 fmt/严格 Clippy/test 提交门禁，也没有进行提交；本次独立探针验证不能替代未来业务修复的门禁和 PG 回归。

L2/L3 已按用户要求完成。后续跨厂商裁决、修复和 closeout 尚未执行，不以本报告代替这些阶段。

STATUS: COMPLETE (L3)
