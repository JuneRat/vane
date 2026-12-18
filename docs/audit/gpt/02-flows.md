# GPT L2 核心链路审计

- **Vendor**：`gpt`；新增问题使用 `GPT-L2-*` 前缀，继承的 L1 问题保留原编号。
- **阶段与日期**：L2；2026-12-05，Asia/Shanghai。
- **基线**：`main`，HEAD `1149771a746b60ab91fdc4ec07685adafc40a3b8`；审计含既有未提交改动的当前工作树，不等同于只审阅 HEAD。
- **路由**：已有 [GPT L1 报告](<01-macro.md>)，本轮仅推进 L2；共享 L0 已存在，没有重跑 prepare。
- **隔离限制**：主代理未展开读取其他厂商报告或共享裁决方案；但 H2 子任务两次对整个文档目录的搜索意外返回其他厂商审计与共享裁决的匹配行，虽未进一步展开，已破坏该切片的完全盲审条件。主代理随后逐项直接重读限定源码核验 H2 证据；这能核实实现事实，不能撤销意外接触。H2 新发现 **GPT-L2-03** 标记为 `ISOLATION_LIMITED`，后续裁决不得把它作为 GPT 的独立共识票。其他链路未依赖这些片段，仍按各自源码证据记录。
- **并行变动**：审计期间工作树新增审批、驱动、测试及数据库文档改动。主代理只复核受影响的已读审批源码和相关文档，未将这些业务改动计为本轮修复；最终锚点以复核后的工作树为准。
- **写入边界**：仅新增本报告；没有修改业务代码、配置、项目规范或既有审计报告，没有执行 Git 提交。
- **证据性质**：以静态调用链和状态转换核验为主；合成 URI 检查单列。下述故障注入和回归场景属于建议验证，不能当作本轮已通过的测试。

## 1. 链路追踪摘要

### H1 · 客户端鉴权 → 任务作用域 → core 取链 → 302 与撤权传播

**实际路径**：[proxy.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/src/proxy.rs#L233) :: `handle` → `intercept` → `oracle_lookup` / `remember_lookup` → `RemoteLinkResolver::resolve_inner`（[sidecar.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/sidecar.rs#L655)）→ core `resolve` → `DirectLinkResolver::resolve`（[resolver.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/resolver.rs#L436)）→ `resolve_candidates` 的作用域 SQL（[media_files.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/media_files.rs#L405)）→ CDN 缓存 / singleflight → `redirect_response`。

- **用户与任务边界**：`intercept` 先检查客户端令牌，令牌不存在或不能编码为 HTTP 头直接 401；Direct Play 在授权缓存或映射缺失时使用客户端自身令牌调用预言机。预言机拒绝或失败终止请求。托管源反推的任务在集合外直接 404，空集合同样 404。显式源 ID 用独立映射键。
- **文件事实优先于 CDN 缓存**：resolver 每次先查询当前 ACTIVE 文件并拒绝跨账号歧义，再检查账号 ACTIVE 和 driver 匹配，之后才查链接缓存。`Some(empty)` 的 SQL `ANY` 不会退化成无作用域查询；`None` 仍是内部共享 resolver 的显式语义。
- **请求取消边界**：resolver 注册独立 fetch 任务，所有调用方等待 watch 结果；调用方超时只结束自己的等待。成功结果先缓存再广播。并未将客户端取消等同于中断刷新或持久化。
- **远程调用边界**：remote resolver 禁重定向、连接超时 5 秒、请求超时 30 秒；core 将错误映射为固定类别，未直接把后端详情写进 sidecar 错误正文。
- **撤权结论**：继续保留 **GPT-L1-02 / P2**。`SnapshotSync::poll_inner` 失败不替换旧表，90 秒只影响健康状态；播放路由和 `ResolveWire` 没有配置修订或实例身份的强制新鲜度校验。core 依传入任务集合查库，无法重建“该集合现在是否仍属于这个实例”的判断。应将“旧 proxy 持续接流，snapshot 持续失败，但 resolve 和媒体预言机仍可用”作为完整触发条件。新快照成功、外部健康摘流和 core 完全不可用的行为不能混为一谈。此行为与 [保留有效路由的既有契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L613) 一致，本轮不升级为无条件越权缺陷。

**本轮未完成**：离线 HTTP Mock 时序复现、严格内部 resolver 的全部入口、缓存命名空间实现及快照发布内部实现未重新深读；不能由上述调用点推断它们已全面通过验证。

### H2 · 凭据加载 / 刷新 → CAS → 双凭据保存与恢复

**实际路径**：[token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L182) :: `load_stored` → `try_persist_pending` / 存储读取 → `refresh_locked` → 进程内账号锁 + `AccountTokenRefresh` 会话锁 → `refresh_under_lock` → 事务外驱动刷新 → `persist` → [credential_store.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/credential_store.rs#L58) :: `PgCredentialStore::store_refreshed` → 加密与 CAS。被上游拒绝后的同步恢复入口为 `CredentialSource::refresh_rejected` → `TokenOrchestrator::refresh_rejected`。

- **双检与版本**：刷新锁内先重放 pending，再比较存储的 token_version；版本已推进就用赢家。CAS 成功返回新版本，冲突读取赢家，后端错误有限退避，耗尽后缓冲新凭据并绑定其产出时的旧 expected_version。pending 重试冲突时移除旧缓冲，再走正常存储读取。
- **持久性**：继续保留 **GPT-L1-01 / P1**。新凭据只在远端刷新成功后返回的 Future 局部状态和随后的进程内 pending 中存在；编排器重建时 pending 为空。数据库持续写入失败再叠加进程退出，无法从旧 refresh token 恢复。该行为已写入内存兜底契约，不能等同于每次重启都会丢授权。
- **取消边界**：`refresh_locked` 本身直接 await 内层，重试耗尽前还未登记 pending。因此如果其所属任务被强制 abort，存在本地 fresh 被丢弃的窗口；但播放普通客户端取消只取消等待，主链已用独立 fetch；同步常规取消也在刷新之后检查。是否有其他生产入口在此时直接 drop / abort，必须衔接调用方和停机排空核验，本轮不新增一个“普通取消必然丢 Token”的 P1。
- **独立错误路径**：`refresh_rejected` 绕过 pending，直接将与被拒 token 不同的数据库旧凭据当成赢家返回，见 **GPT-L2-03 / P2**。这与 pending 后进程退出是不同触发和恢复路径。
- **行级加密**：`PgCredentialStore::load` 用账号 AAD 解密，再通过凭据构造入口还原；保存同样按账号密封，将仓储 CAS 结果映射为 Applied / NotFound / VersionConflict。底层 SQL 的全部版本谓词本轮未打开，不能据映射层声称事务已完整复验。
- **双凭据会话**：[combined_auth.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/combined_auth.rs#L527) :: `authorize` 对照 Cookie / OpenAPI 的实际 UID；`prepare` 捕获 token_version / event generation，`persist` 按 AccountEvents → AccountTokenRefresh 顺序取得锁，再将 Expected 和会话 ID 交给共同保存接口。进入 Saving 后普通取消、到期和会话 shutdown 不取消保存。后台管理器强制 abort 是否仍能打断 Saving，以及数据库共同保存的真实事务谓词，保留为 L3 核验项。

**持久化锚点**：[token.rs:591](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L591) :: `TokenOrchestrator::persist`。

```rust
                        tracing::error!(account = %account_id, "fresh tokens buffered in memory; persistence retried on next load");
                        return Ok((fresh, expected_version));
```

**普通取消保护锚点**：[combined_auth.rs:281](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/combined_auth.rs#L281) :: `Sessions::cancel`。

```rust
        if s.state == State::Saving {
            return Err(Failure::Saving);
```

**本轮未完成**：凭据写入故障、重新授权与 pending 交错、持久化期间强制终止及进程重建测试。H2 的隔离限制见报告开头和 §4.2。

### H3 · 手动范围 FULL / 部分运行 → 物化 → 删除预算与审批

**实际路径**：[pipeline.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs#L1312) :: `run_scoped_full` / `try_reserve` → `prepare_run` → `run_with_guard` → `run_locked` → `RunCtx::execute` → 列举与页提交 → [materialize.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs#L100) :: `run` → FULL 专用 [deletes.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/deletes.rs#L28) :: `run` → 缺失计数 → 双维预算 → 冻结或删除。冻结后的管理员操作进入 [approval.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs#L133) :: `approve_pending` → `approve_locked` → DB 重校验 → 事务外远端复核 → 执行前行版本复查 → 本地删除 → 审批与文件状态提交。

- **范围边界**：`RunCtx::covers` 以字面组件边界判定，`A` 不涵盖 `AB`；基数查询使用 `starts_with(remote_rel_path, scope || '/')`，未把 `%`、`_` 当成通配符。暂停 FULL 只接受同一显式目录恢复；其他模式或不同目录请求返回忙碌，不隐式扩大目标。
- **删除资格**：列举暂停、鉴权中止或失败目录非零，均在差分和删除前返回。物化返回显式暂停或中止时也不会进入删除。非 FULL 不调用删除模块，删除模块自身再次拒绝非 FULL；部分模式不收敛范围外孤儿意向，也不按“未见”采纳其他远端身份。
- **安全落位**：新建和移动使用内核非覆盖原语，目标冲突或原语不支持都不回退为覆盖式移动；新建纳管与部分意向恢复检查强指纹。普通内容更新和删除则有下述 **GPT-L2-01** 所述的持盘对象归属缺口。
- **锁与取消**：[fsops.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/fsops.rs#L36) :: `with_task_lock` 在 task-local 保存同一任务锁；`BlockingFs::run` 将锁引用和准入许可移入 blocking 闭包。异步 future 取消后，已经开始的磁盘操作仍持有任务锁和许可，未见“只取消等待就释放磁盘隔离”的捷径。
- **事务与远端调用**：页提交调用将暂存页与断点交给同一仓储接口，目录快照在之后单独幂等写入。审批的远端复核位于事务外，执行前重新核对冻结行版本，最后才调用共同提交接口。仓储内部冻结 / 审批事务实现本轮未深读，不把调用名视为其原子性已被再次证明。
- **审批限流**：`RecheckCtx::acquire` 在真实请求发生前报告 Sync 成功，错误路径未更新共享 429 冷却，见 **GPT-L2-02**。

**本轮未完成**：双 worker 下全局断点与各自页提交的并发故障注入；审批搜索结果达到上限的完整性核验；物理删除后、数据库提交前退出的恢复演练。三者均列为 L3 重点，不以疑点替代已证问题。

### H4 · Cookie 采集 → generation 线索 → 持久 EVENT 批次 → 终态确认

**实际路径**：[server/events.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/events.rs#L79) :: `EventService::tick` → `tick_account` → `snapshot` → `commit_snapshot` / `commit_partial`（[db/events.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/events.rs#L95)）→ `due_jobs` → `EventService::process_batch` → `SyncEngine::try_reserve_event_batch` → `attach_batch` → `RunRegistry::spawn` → `ReservedRun::run` → `EventService::reap` → `finished_links` / `finish_link`。

- **快照与线索事务**：`commit_observation` 在同一短事务中按 source generation + enabled 锁定事件源，写任务提示并更新快照。完整提交推进完整快照和成功时间；部分提交只保存去重前缀，不覆盖完整快照，也不推进完整成功时间。网络采集与当前位置查询均在事务外。
- **截断边界**：`tick_account` 对不完整前缀只派发已看到的新增 / 变化，不把旧记录未见当成消失。事件本身始终是复核提示；引擎侧 EVENT 不进入缺失计数、删除或水印更新。
- **版本保护**：新提示合并递增 job generation；`finish_link` 仅在当前 generation 等于受理版本时清 pending / 更新待核对状态，释放关联还必须匹配原 run_generation 和 run_id。因此旧批次不会确认新提示，也不能解除后来运行的关联。
- **准入与执行顺序**：`try_reserve_event_batch` 先取得任务 try-lock，持久化 EVENT 运行及完整选择断点；`process_batch` 关联受理版本后才派发后台运行。关联失败会在仍持锁时尽力结束空运行。准入与关联不是同一事务，关联前进程退出的恢复语义允许重复核对，未关联提示不能被提前确认。
- **容量边界**：同时处理账号数为 2、事件同步批次许可为 4；许可不足直接延后，许可随后台运行持有。账号锁与 EVENT 任务锁均走 try-acquire，未据共享池上限推断死锁。重启恢复后的整体并发公平性尚需其他调度入口证据。

**版本守卫锚点**：[db/events.rs:310](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/events.rs#L310) :: `finish_link`。

```rust
        pending=CASE WHEN generation=$2 THEN FALSE ELSE pending END,
        needs_review=CASE WHEN generation=$2 THEN $4 ELSE needs_review END,
```

**关联守卫锚点**：[db/events.rs:313](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/events.rs#L313) :: `finish_link`。

```rust
        run_generation=NULL,run_directory_id=NULL,run_requires_review=FALSE,run_known=FALSE,updated_at=NOW()
        WHERE id=$1 AND run_generation=$2 AND last_run_id=$3")
```

**本轮结论与边界**：该切片未确认独立新增缺陷。目录核对具体实现本轮未打开，不能声称已证明根事件不递归、实时祖先收窄和批次上限；将其列入 L3。即时收尾失败后，若源停用 / 账号失活，周期入口在 `reap` 前即返回，需核验其他补偿入口。此条件性活性疑点与直接取消后的同进程恢复，均不先登记为已证 P2。

### H5 · 部署引导 → 数据库身份 / URI → 大任务物化容量

**实际路径**：[根 Compose](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/docker-compose.yml#L19) 与 [fnOS Compose](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/deploy/fnos/compose.yaml#L20) 注入数据库连接串及初始化身份 → 同步准入及任务锁 → [materialize.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs#L100) :: `run` 加载 staging、live 实体 / 路径 → 命名占用集合与身份索引 → 逐文件物化；FULL 删除再次读取 live 集合。

- **URI**：两份配置仍直接将原始密码插入 URI。仅使用合成值执行标准库 URI 结构检查：普通密码正常，含 `#`、`/`、`?` 时无法按期望还原 host / password / database path；对 userinfo 百分号编码后可以还原。该检查支持 **GPT-L1-05 / P2** 的结构性判断，不是 SQLx 实际连接或 Docker 初始化验收。合成 `a%b` 在本次解析器检查中没有结构错误，不能据此宣称所有含 `%` 的密码必定失败。
- **权限**：应用 URI 与 `POSTGRES_USER` 继续复用同一用户名，支持 **GPT-L1-04 / P2** 的部署治理结论；实际实例是否人工降权、迁移角色及备份权限未连接检查。初始化角色的权限风险保留原编号，不新增“SQL 注入”或“容器逃逸”的未证结论。
- **容量**：部分运行读取本轮 ID 的完整实体，但仍查询整个任务的本地持盘路径；FULL 读取任务全部 live 实体，删除阶段还会再次读取、过滤 live。staging、身份索引、命名占用以及所选页中的字符串同时驻留，页大小和目录并发不能约束这一峰值。继续保留 **GPT-L1-03 / P2**，属于 [已公开的线性内存限制](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L570)；没有 RSS 压测数据，不给出臆测的 OOM 文件数。
- **准入**：本轮已核验手动任务准入和 EVENT 任务锁采用 try-acquire，不能将瞬时拒绝误称死锁。组合根后台 / 刷新分池的装配沿用 L1，未重新打开装配或锁管理源码，因此没有声称本轮完整验证了全局调度公平性。

## 2. L2 新增问题清单

当前已证新增 **3 项：P0 0 项、P1 1 项、P2 2 项**。它们由本轮具体执行路径支持；L1 的 5 项保留原编号，避免在后续裁决时重复计算根因。后续章节的条件性疑点不计入已证问题数量。

### GPT-L2-01 · P1 · 登记路径不等于当前文件归属，外部替换后仍可能被覆盖或删除

**锚点 A**：[deletes.rs:180](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/deletes.rs#L180) :: `unlink_registered`。

```rust
            match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => fsops::unlink_file(&dir, &name)?,
```

**锚点 B**：[approval.rs:392](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs#L392) :: `unlink_with`。

```rust
            match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => fsops::unlink_file(&dir, &name)?,
```

**锚点 C**：[materialize.rs:1101](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs#L1101) :: `ensure_owned_content`。

```rust
        .is_some()
        .then(|| row_fingerprint(ctx, row))
```

该值仅在 `ctx.repair.is_some()` 时构造旧文件指纹。普通同步即使读到不同内容，仍可进入下面的替换分支。

**锚点 D**：[materialize.rs:1137](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs#L1137) :: `ensure_owned_content`。

```rust
            drop(tmp);
            if let Err(error) = fsops::rename_replace(&dir, &tmp_name, &name) {
```

**锚点 E**：[fsops.rs:329](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/fsops.rs#L329) :: `unlink_file`。

```rust
pub fn unlink_file(dir: &File, name: &str) -> io::Result<()> {
    match fs::unlinkat(dir, name, AtFlags::empty()) {
```

**触发条件**：原本受管的路径已有登记。媒体服务器、用户或其他工具随后删除原文件，在同一路径写入不同的常规文件，或者改写该路径的元数据；数据库行仍保留原路径和版本。之后发生下列任一动作：

1. 远端文件达到缺失宽限且未超删除预算，执行 FULL 自动删除；
2. 已冻结条目通过数据库和远端缺失复核，管理员批准删除；
3. 普通同步重新生成 STRM，或远端元数据变化触发内容更新。

前两条直接按路径 unlink；第三条对普通受管更新没有旧内容归属检查。数据库 `row_version` 和任务锁不能发现外部写者造成的文件替换。`O_NOFOLLOW` 与 dirfd 防止跟随目录符号链接，不证明目录项仍是原文件；`NOREPLACE` 也不覆盖这两条删除路径或普通更新的替换式 rename。

**影响面**：可能丢失外部替换后的 STRM / NFO / 图片 / 字幕，且数据库可以记录为成功删除或成功更新。删除预算只能限制自动删除数量；单个文件仍足以触发本项，管理员审批也没有额外的本地内容归属确认。本轮已经通过静态路径确认缺少该检查，尚未执行真实故障注入。

**契约边界**：[现有安全契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L280) 主要按“已登记路径”定义管理归属，并允许同一 file_id 的受管更新。因此本项精确描述的是**外部替换后，历史路径登记无法辨别当前对象归属的保护缺口**，不声称任意未登记文件会被遍历删除，也不将普通受管内容更新一概判为违规。需要在治理时明确外部替换 / 改写是否退出托管，避免实现与用户对共享目录的预期冲突。

**建议与验证**：对异内容或无法证明归属的目标保守拒绝破坏性操作，记录本地占用冲突；强指纹、持盘身份及其有效期应采用一致策略。没有远端 SHA1 的元数据尤其不能靠大小认定归属。仅在 syscall 前做一次 stat / hash 不能承诺抵御恶意并发替换，仍须明确对外部写者的信任边界。未来补充覆盖“同名不同内容的外部替换 → 自动删 / 审批删 / 普通更新”的回归，并以缺失、原内容、普通未登记邻居文件作为对照；校验失败应保留磁盘对象，不能只把 DB 记为成功。

### GPT-L2-02 · P2 · 审批远端复核提前报告成功，真实 429 未反馈共享冷却

**锚点 A**：[approval.rs:126](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs#L126) :: `RecheckCtx::acquire`。

```rust
        self.governor
            .on_success(self.account_id, crate::Domain::Sync);
```

**锚点 B**：[approval.rs:504](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs#L504) :: `recheck_once`。

```rust
        Some(sha1) => {
            ctx.acquire().await?;
```

紧随其后才调用驱动搜索；无 SHA1 的目录列举同样先 `acquire` 再请求。获取本地配额成功被提前当成上游请求成功。

**锚点 C**：[approval.rs:264](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs#L264) :: `SyncEngine::approve_locked`。

```rust
                        tracing::error!(error = %e, "remote recheck aborted; remaining entries stay pending");
                        aborted = Some(e.to_string());
```

**锚点 D**：[pipeline.rs:586](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs#L586) :: `RunCtx::cool_down`（同账号同步主链的对照实现）。

```rust
            .governor
            .on_rate_limited(self.account_id, Domain::Sync);
```

该函数继续将对应冷却期限保存到账号；审批模块没有对应调用。已完整搜索审批模块，唯一的 governor 结果反馈是锚点 A 的提前 `on_success`。

**触发条件**：审批使用默认远端复核，真实搜索 / 列目录请求被网盘返回 429，或在 Sync 熔断半开探测期间返回错误。审批会中止当前条目的后续复核并保留未验证项，但该失败没有按共享状态机调用 `on_rate_limited`、调整账号共享熔断 / AIMD 或持久化同步冷却；此前却已报告过成功。

**影响面**：共享限流器可能把失败探测误作成功；同账号后续审批及其他同步操作不能从此次真实 429 获得一致的退避信号，造成重复请求和运行状态 / 冷却观测偏差。此项不表示审批把未验证文件当成缺失，也不表示本地配额申请本身被绕过。协议驱动保持无状态，不能指望该调用自动更新组合根 governor 和数据库冷却。

**建议与验证**：真实驱动成功后再报告 Sync 成功；对真实 429 复用现有账号冷却服务，持久期限与 governor 对齐，且不把本地准入拒绝计为上游 429。未来用离线 Mock 验证半开 → 429、首次成功、鉴权重放后 429、本地配额拒绝，并断言其余未验证审批项保留 PENDING。

### GPT-L2-03 · P2 · pending 新凭据被拒时，恢复入口会回退到数据库旧凭据

**隔离标记**：`ISOLATION_LIMITED`。以下控制流已由主代理直接重读源码确认；由于 H2 子任务曾意外接触其他审计搜索片段，本项不能参与独立厂商共识加权。

**锚点 A**：[token.rs:187](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L187) :: `TokenOrchestrator::load_stored`。

```rust
        if let Some(buffered) = self.try_persist_pending(account_id).await? {
            return Ok(buffered);
```

**锚点 B**：[token.rs:394](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L394) :: `TokenOrchestrator::refresh_rejected`。

```rust
        if stored.credentials.access_token().expose() != rejected.access_token().expose() {
            return Ok(stored.credentials);
```

**锚点 C**：[token.rs:642](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L642) :: `TokenOrchestrator::try_persist_pending`。

```rust
                // Still cannot persist: keep using the fresh pair from memory
                // under the version it was produced from; no store read.
```

**锚点 D**：[pipeline.rs:469](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs#L469) :: `RunCtx::refresh_creds`。

```rust
            .refresh_rejected(self.account_id, rejected)
            .await
```

该调用继续将被拒凭据交给 `CredentialSource::refresh_rejected`；其生产实现在 [token.rs:686](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L686) :: `CredentialSource::refresh_rejected` 直接转调本项入口。

**触发条件**：一次远端刷新产生新凭据 B，但 CAS 写入持续失败，数据库仍保存旧凭据 A；`load_stored` 从 pending 返回 B。之后 B 因自然过期、被新登录踢掉等原因收到 AuthExpired，而数据库此时可读、pending 尚未成功提交（例如数据库可读但持续写入失败）。同步或审批调用 `refresh_rejected(account, B)`。

**实际结果与影响**：该方法不先检查 pending，而是读取 A；仅因 A 的 access token 与 B 不同，就把 A 判作并发赢家返回。不同 token 不能证明 A 更新，因此重放反而使用旧凭据。同步主链仅允许一次刷新重放，可能因错误凭据再次被拒而中止；审批也可能中止并保留待审项。pending 本身仍保留，本项不等同于永久丢失 refresh token，也不表示普通可成功写库的刷新会受影响。

**建议与验证**：让被拒恢复入口与正常加载使用同一 pending / 版本事实源；在账号互斥下先解决 pending 与 CAS 冲突，确认真正的新赢家，避免仅凭 access token 不同判定先后。不能简单丢弃 pending 或对仍可用的新 refresh token 再使用旧 refresh token。未来用确定性内存存储 Mock 构造“读成功 / 写失败、B 缓冲、B 被拒、数据库仍为 A”，断言不返回 A；以 CAS 成功、重新授权版本已赢、数据库读失败作为对照。

## 3. L1 问题的本轮处置

| 原编号 | L2 结果 | 严重度与处理边界 |
| --- | --- | --- |
| GPT-L1-01 | 已直接复核内存 pending、锁与 CAS、重建为空；保留 | P1；属于已公开的恢复缺口；H2 过程隔离受限，不额外作为独立共识票 |
| GPT-L1-02 | 已沿 proxy → wire → core → scoped SQL 补充证据；保留 | P2；依赖快照失联但 resolve 可用及旧节点继续接流，实际摘流仍需验证 |
| GPT-L1-03 | 补充部分运行的全任务路径集合与 FULL 删除再次加载；保留 | P2；已知线性内存限制，RSS / NAS 负载验收未做 |
| GPT-L1-04 | 两份部署配置继续复用初始化 / 运行身份；保留 | P2；实际角色权限、旧卷升级和备份所需权限留待隔离环境人工核验 |
| GPT-L1-05 | 合成 URI 结构检查支持保留；未连接数据库 | P2；手工密码含结构分隔符时触发，不将安全字符密码判失败 |

## 4. 覆盖范围、验证与条件性疑点

### 4.1 源码预算

本轮主代理及两个同厂商只读子任务合计深入读取 **14 个不同 Rust 源码文件**，低于 15 个上限；子任务没有新增其他源码深读。大文件仅追踪本轮链路需要的函数与状态，未声称逐行通读全部测试。H2 的独立性限制不因只读或后续源码复核而消失。

1. [proxy.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/src/proxy.rs)
2. [sidecar.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/sidecar.rs)
3. [resolver.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/resolver.rs)
4. [media_files.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/media_files.rs)
5. [token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs)
6. [combined_auth.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/combined_auth.rs)
7. [credential_store.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/credential_store.rs)
8. [pipeline.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs)
9. [materialize.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs)
10. [deletes.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/deletes.rs)
11. [approval.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs)
12. [fsops.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/fsops.rs)
13. [server/events.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/events.rs)
14. [db/events.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/events.rs)

补充读取根规范、当前阶段指引、GPT L1、相应架构 / 数据库与协议章节、同步安全验证记录及两份 Compose。没有读取本地环境文件、凭据、真实媒体、依赖源码、锁文件或构建产物；H2 子任务的审计搜索越界已在开头披露，不能声称全轮完全盲审。

### 4.2 已执行与未执行

- 已确认仓库位置、分支、HEAD 和既有工作树改动；本轮审计基线与 L1 相同 HEAD。
- 已完成上述函数调用及关键状态转换的静态核验。
- 已用 Python 标准库对 5 组合成密码做 URI 结构检查：普通密码、fragment / path / query 分隔符及字面 `%`；检查没有读取环境或连接串，没有访问数据库或网盘。
- 已核对 70 个本地链接、3 个新增问题编号和 8 个交接文件；17 组两行特征代码均与最终复核源码的锚点逐项一致。
- 仅新增审计文档，依 [项目文档门禁](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/AGENTS.md#L32) 未运行 Cargo fmt / clippy / test；没有运行前端构建、真实 PG、Docker、网盘、播放、慢盘或 RSS 压测，也没有把历史验收视作本轮实测。

起始工作树有既有 Rust、Web、设计文档和构建产物修改，以及未跟踪的播放诊断与审计文档。完整初始清单见 [L1 基线记录](01-macro.md#L188)，与本轮起始 `git status --short --branch` 一致；这些不是本轮修复成果。

中途复查还新增以下 dirty 文件，均为并行工作，本轮没有写入它们。审批调用侧已复核；驱动、测试内容没有为本轮另行展开或执行，不能宣称本轮验证了该修复。

```text
crates/vane-drivers/src/lib.rs
crates/vane-drivers/src/open115/api.rs
crates/vane-drivers/src/open115/mod.rs
crates/vane-drivers/src/open115/model.rs
crates/vane-drivers/tests/open115_wire.rs
crates/vane-server/tests/common/mod.rs
crates/vane-sync/src/approval.rs
crates/vane-sync/tests/common/mod.rs
crates/vane-sync/tests/sync_pg.rs
docs/database.md
```

### 4.3 条件性疑点（不计入新增问题）

1. **双 worker 全局断点与页提交顺序**：[pipeline.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs#L1058) :: `bfs_worker` 先在共享内存 advance 并生成全局 snapshot，再释放状态锁、异步提交当前 worker 的页。另一个 worker 的 snapshot 因而可能包含前者尚未提交的进度。必须核验 [sync_runs.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/sync_runs.rs) :: `commit_page` 是否有足够的序列化 / 提交确认屏障；若没有，存在“后一个全局断点先持久化 → 进程退出 → 前一页暂存尚未保存”的跳页风险。仓储实现本轮未打开，不将其报为已证数据丢失。应通过调度屏障控制两次提交交错，而非只测单 worker 正常续扫。
2. **审批搜索完整性改动的验证范围**：初读 [approval.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs#L496) :: `recheck_once` 时，返回集合未见 file_id 就判 Missing；审计期间并行改动已改为先看 `hits.entries`，只有 `hits.complete` 才判 Missing，否则中止复核并保留待审。相应 [完整性契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md#L359) 已同步。因此旧调用侧疑点已不适用于最终复核版本，本轮不登记该项缺陷；驱动生成 complete 标志、原始满页及转换丢行的行为没有深读，L3 只核验新保护及回归证据，不重复假定它仍然缺失。
3. **EVENT 收尾活性与历史引用保护**：即时收尾失败叠加事件源停用 / 账号失活时，需确认还有周期补偿入口；运行 future 被直接取消与进程退出启动对账属于不同路径。数据库文档已经声明保护 [仍被事件核对引用的历史](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md#L25)，不能直接假定历史清理会删掉关联。L3 应核对实现与契约，不把条件推测登记为孤儿队列缺陷。
4. **同名替换的并发边界**：GPT-L2-01 已证明静态归属检查缺口，但抵御外部恶意进程在检查与 syscall 之间替换文件的要求尚未定义。任何后续修复都不能仅凭一次 stat 就宣称消除了全部本地竞态。

5. **刷新与 Saving 的强制取消**：[token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L443) :: `refresh_locked` 直接 await 刷新 / 保存；[combined_auth.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/combined_auth.rs#L325) :: `WorkerGuard::drop` 会在 worker 被取消时终结忙碌会话。需要区分普通取消保护和后台任务管理器强制 abort，在上游成功至 CAS、COMMIT 往返及停机宽限届满分别核验。不把可取消的 await 本身当作已证明可从普通生产请求触发的凭据丢失。

## 5. Handoff（给下一会话 L3）

选择以下 **8 个高风险文件**，按先验证破坏性 / 持久性边界再验证收尾的顺序推进；它们是 L3 的起始集合，不要求本会话继续读取。L3 仍应遵守独立的 15 文件预算；附带依赖必须计数。

| 高风险文件 | 入口符号与重点疑点 | 建议验证 |
| --- | --- | --- |
| [pipeline.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs) | `bfs_worker`、`RunCtx::commit_page`、`ReservedRun::run`、`try_reserve_event_batch`：全局断点先推进后提交；准入后取消 / 关联前退出 | 双 worker 屏障交错；断点不跳过未保存页；直接取消与返回 Err 分别覆盖 |
| [sync_runs.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/sync_runs.rs) | `commit_page` 及运行启动 / 对账 / 收尾接口：与上项联合判断原子性，不能只证明单次事务 | 页 A 延迟、页 B 先完成后退出；同一 run_seq 续扫不误删；EVENT 关联历史保护 |
| [materialize.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs) | `ensure_owned_content`、`move_row`、`converge_orphan_intent`、`run`：GPT-L2-01 的旧内容归属、移动源、意向恢复与集合峰值 | 替换普通文件 / symlink / 无 SHA1 元数据；保持新建 NOREPLACE、零覆写纳管与部分范围边界 |
| [approval.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs) | `RecheckCtx::acquire`、`recheck_once`、`unlink_with`：GPT-L2-01/02，搜索截断不能当远端缺失 | 真实 429 与本地拒绝对照、半开失败、搜索满页、审批后外部替换、unlink 后提交失败 |
| [token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs) | `refresh_locked`、`persist`、`try_persist_pending`、`refresh_rejected`：GPT-L1-01 / GPT-L2-03，后台取消、pending 版本与重新授权交错；H2 隔离受限 | 远端成功 / DB持续写失败 / 进程重建；B 缓冲后被拒不回退 A；双凭据换代不被旧 pending 覆盖 |
| [sidecar.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/sidecar.rs) | `SnapshotSync::poll_inner`、`resolve`、`RemoteLinkResolver::resolve_inner`：GPT-L1-02，过期授权 / 低修订 / 304 健康状态 | snapshot 与 resolve 独立故障，撤绑定 / 停用实例，摘流及恢复成功的对照 |
| [server/events.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/events.rs) | `EventService` 的派发与终态收尾：运行已持久化但关联未完成、源停用后的补偿 | attach 前后退出，后台取消 / 即时收尾失败，旧 generation 终态不确认新提示 |
| [sync/events.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/events.rs) | EVENT 目录核对入口：实时祖先关系、批次恢复、根事件范围、页 / 目录上限；本轮未打开 | 根事件不递归；越界 / 未知保留待核对；20 页 / 256 目录和恢复重定位不扩大范围 |

部署角色拆分和 URI 引导仍为原 L1 治理项，应在隔离新卷 / 旧卷环境人工核验；容量结论需补完整同步 RSS 与并发测量。上述交接不授权业务修复或提交。

**阶段交接**：L2 完成。请新开会话，使用 `开始分层审计 vendor=gpt` 再次触发以进入 L3。本会话不推进 L3、裁决或修复；H2 的隔离限制随交接保留，不能因进入下一阶段而恢复为独立共识证据。

STATUS: COMPLETE
ISOLATION: LIMITED (H2; GPT-L2-03 excluded from independent-vendor consensus weighting)
