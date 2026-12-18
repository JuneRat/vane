# GPT L1 宏观架构审计

- **Vendor**：`gpt`；本报告全部问题使用 `GPT-L1-*` 前缀。
- **阶段**：L1；日期：2026-12-05，Asia/Shanghai。
- **基线**：`main`，HEAD `1149771a746b60ab91fdc4ec07685adafc40a3b8`，版本 `0.4.0-dev`；审计对象为含既有未提交改动的当前工作树。
- **路由**：本厂商首份宏观报告；复用已有 [L0 快照](<../00-repo-snapshot.md>) 与 [静态扫描记录](<../00-static-scan.md>)，没有重跑 prepare。
- **隔离**：没有读取其他厂商目录。共享 L0 含厂商报告链接及厂商分析；未打开这些链接，未将其中的分析或容量模型作为本报告证据。以下发现由本轮源码与配置审阅得出。
- **读写边界**：本轮仅新增本报告，没有修改业务代码、共享 L0、既有配置或项目规范，没有提交 Git。

## 1. 系统画像

Vane 是面向自托管 NAS 的网盘媒体入库与播放系统：将 115 网盘文件物化为本地 STRM 与小体积元数据，经媒体用户鉴权后返回 CDN 单跳 302，转码交给 Emby/Jellyfin 回源处理。

技术栈为 Rust Edition 2024 / Tokio / Axum / Hyper / reqwest-rustls、PostgreSQL 18 / SQLx、moka / ArcSwap，以及 React / TypeScript / Vite。运行形态是单二进制 `all`，或单 `core` 加多个无状态 `proxy`；多 core 配额协调不属于已支持范围。依据：[架构总览](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L11)、[core/proxy 契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L572)。

| 模块 | 职责与生产内部依赖 | 本轮结论 |
| --- | --- | --- |
| `vane-core` | 领域实体、枚举、凭据端口、路径和加密；无内部依赖 | 清单符合约定；抽查实体保持私有字段与受检还原入口 |
| `vane-drivers` | 无状态网盘协议适配；仅依赖 core | 清单符合约定；未深入协议实现 |
| `vane-db` | 仓储、行映射、迁移与锁；仅依赖 core | 清单符合约定；抽查热路径和物化输入查询 |
| `vane-proxy` | 用户鉴权、映射、302 与透明反代；仅依赖 core | 未见 DB/驱动反向依赖；授权新鲜度存在下述条件性风险 |
| `vane-sync` | 扫描、物化、删除与审批；依赖 core/drivers/db | 编排把部分扫描与 FULL 删除分开；容量仍与任务规模相关 |
| `vane-server` | 唯一组合根，装配其余五个 crate | 共用一份配额器、令牌编排器和锁管理器；server 的测试自引用不算生产依赖环 |

依赖依据：六个清单分别为 [core](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-core/Cargo.toml)、[drivers](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-drivers/Cargo.toml)、[db](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/Cargo.toml)、[proxy](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/Cargo.toml)、[sync](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/Cargo.toml)、[server](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/Cargo.toml)。

数据事实源是 PostgreSQL；磁盘写前意向、暂存项与断点负责恢复，路由 ArcSwap 与 proxy 快照是派生状态。CDN 缓存、活跃播放、日志和节点心跳属于有界或短期运行态，不应作为文件归属或删除依据。需要特别区分：刷新后尚未持久化的新凭据具有不可再生性，不能等同于这些可重建缓存。

## 2. L1 问题清单

共 **5 项：P0 0 项、P1 1 项、P2 4 项**。其中包含已公开的容量限制与依赖部署条件的风险，不等同于 5 个新增实现缺陷。P1 具有明确故障前提；本轮未运行故障注入。未发现足以建议停止后续审计的架构硬伤。

### GPT-L1-01 · P1 · 刷新成功后的新凭据只有内存兜底，数据库故障叠加进程退出会丢失恢复能力

**证据锚点 A**：[token.rs:127](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L127) :: `TokenOrchestrator`。

```rust
    locks: AccountLocks,
    pending: Mutex<HashMap<AccountId, PendingPersist>>,
```

**证据锚点 B**：[token.rs:549](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L549) :: `TokenOrchestrator::persist`。

```rust
                        tracing::error!(account = %account_id, "fresh tokens buffered in memory; persistence retried on next load");
                        return Ok((fresh, expected_version));
```

**现状与触发**：115 刷新成功即令旧 refresh token 作废，随后才 CAS 写入新凭据。写库有界重试耗尽后，将唯一的新凭据对存入进程内 `pending`，后续 `load_stored` 才再次尝试保存；没有独立持久化恢复记录。`new` 初始化空映射；[app.rs:547](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/app.rs#L547) :: `App::shutdown` 排空运行和取链任务、刷新配额、关闭连接，未提供待保存凭据的持久恢复步骤。协议失效语义和当前内存策略也写于 [Token 轮换契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L187)。

**风险**：本进程已收到成功轮换的新凭据，该版本写库持续失败，尚无后续有效凭据成功入库，而进程在内存重试保存成功之前退出时，持久存储只剩失效的旧 refresh token。旧 access token 尚可用一段时间，不能恢复后续刷新能力，最终需要管理员重新扫码；影响的是受影响账号的后续刷新、同步及新取链，并不表示全部播放立即中断。即便数据库随后恢复，也无法从空内存重建已丢失的凭据。普通数据库故障、普通重启或已成功保存赢家凭据的 CAS 冲突，均不单独构成本项触发条件。

**边界与建议**：这是现有内存兜底方案的崩溃恢复缺口，文档已经描述内存策略，并非声称当前实现违反该段策略。锁与 CAS 解决并发，不能解决远端轮换和本地提交之间的持久性窗口。L2 应评估行级 AAD 加密的本地恢复记录及启动重放、后台重试与停机处理；任何方案都必须承认“上游已轮换但响应未收到”的不可完全消除窗口，不能承诺跨系统原子提交。验证优先覆盖“收到新凭据 → 写库持续失败 → 重建进程 → 数据库恢复”。

### GPT-L1-02 · P2 · 未按健康状态摘流时，过期路由可能延续已撤销的任务授权

**证据锚点 A**：[sidecar.rs:836](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/sidecar.rs#L836) :: `SnapshotHealth::ready_at`。

```rust
    pub fn ready_at(&self, now: Instant) -> bool {
        self.age_at(now).is_some_and(|age| age < SNAPSHOT_MAX_AGE)
```

**证据锚点 B**：[main.rs:423](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/main.rs#L423) :: `run_proxy`。

```rust
        if let Err(e) = bind(addr, shutdown_rx.clone(), &mut servers, move |port| {
            proxy.proxy_router(port)
```

**证据锚点 C**：[sidecar.rs:450](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/sidecar.rs#L450) :: `ResolveWire`。

```rust
    play_key: String,
    allowed_tasks: Option<Vec<uuid::Uuid>>,
```

**现状与触发**：`SnapshotSync::spawn` 轮询失败后保留旧表；90 秒只令独立的 `/healthz` 返回 503。播放监听器没有接入该健康状态。[proxy.rs:233](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/src/proxy.rs#L233) :: `handle` 从请求快照选择实例；`intercept` 按该表中的 `allowed_tasks` 收窄权限。内部取链请求携带任务集合，但没有实例 ID 或配置修订号；core 的 `resolve` 将集合交给 resolver，后者及 [media_files.rs:425](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/media_files.rs#L425) :: `resolve_candidates` 只核对活跃文件、账号和传入集合，无法验证旧集合是否仍是当前实例的绑定。

**风险**：proxy 原来持有目标任务权限；管理员仅撤销 Vane 任务绑定或停用实例，但目标网盘账号/文件与媒体用户权限仍有效；此时 `/snapshot` 持续失败或不能通过校验，媒体上游与 core `/resolve` 仍可用，而旧 proxy 继续接收流量、未被健康策略摘流。这组条件下，旧 proxy 上的 Vane 任务授权没有明确的最大失效时间，仍持有效媒体用户令牌的请求可能继续利用旧任务集合获取 302；普通 API/转码透传也继续使用旧路由。L1 尚未复现这组条件，不对现有部署已发生越权作结论。

**边界与建议**：[架构 §9.4](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L613) 已明确保留最后有效路由并依赖外部摘流；当前行为符合该设计。项目未在已读契约中承诺撤权最大延迟，本轮也未核实实际部署是否正确摘流，因此归为 P2 部署/授权新鲜度风险。core 完全不可达时新的远端取链会失败；成功拉取新快照会收敛；已经发出的 CDN URL 有其独立有效期，不属于本项。L2 需用离线 Mock 分别控制 snapshot/resolve 可用性，复现撤权后继续请求，再判断应强化部署约束、核定过期授权拒绝策略，或让 core 按实例身份、修订及当前绑定重新收窄授权，同时保留内部 shared resolver 的显式语义。

### GPT-L1-03 · P2 · 已知容量限制：同步物化按任务规模占用内存，局部修复也读取全任务路径

**证据锚点 A**：[materialize.rs:100](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs#L100) :: `run`。

```rust
    let staged = sync_runs::staged_items(pool, ctx.run_id).await?;
    let staged_ids: HashSet<&str> = staged.iter().map(|i| i.file_id.as_str()).collect();
```

**证据锚点 B**：[media_files.rs:539](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/media_files.rs#L539) :: `live_local_paths`。

```rust
        "SELECT local_rel_path FROM media_files WHERE task_id=$1 AND status<>$2 AND local_rel_path IS NOT NULL"
    ).bind(task_id.as_uuid()).bind(FileStatus::Deleted.as_str()).fetch_all(pool).await?)
```

**现状与触发**：staging 一次 `fetch_all`，FULL 再读取任务全部 live 实体，建立身份索引与命名保留集合。部分扫描已通过 `list_staged_live` 减少完整实体读取，但仍通过 `live_local_paths` 读取全任务持盘路径。小范围 EVENT、PATH_TRIGGER 或显式文件修复的命名保留成本因此仍是 O(任务文件数)；多个后台任务可同时保留各自集合。

**风险**：大任务或并发物化使 core 的内存峰值随库规模增长，可能影响同进程播放与控制面；进程资源耗尽时，重启恢复还会再次构建这些集合。[后台任务锁准入](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L568) 已有每进程 4 个上限，并非无限并发，但该上限不约束单任务集合规模。没有实测依据可给出必然 OOM 的数量门槛，不能把扫描页大小或目录并发限制当成物化内存上限。

**边界与建议**：这是 [0.4 容量契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L570) 已公开的限制；[既有验证记录](../../history/validation/validation-0.4.md#L27) 只给出 1 万/10 万条内存记录的索引时间，没有给出完整同步 RSS 或目标 NAS 容量结论。哈希索引已经改善匹配复杂度。L2 应按所选目录/精确文件集合核查内存峰值与并发倍数，优先考虑局部命名查询、分页/分块输入及整体预算，必须保留跨范围路径占用和唯一匹配语义。本轮未做 RSS 或慢盘压测。

### GPT-L1-04 · P2 · 默认运行数据库身份复用初始化超级用户

**证据锚点 A**：[docker-compose.yml:20](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/docker-compose.yml#L20) :: `services.vane.environment`。

```yaml
      VANE_DATABASE_URL: postgres://${VANE_PG_USER:-vane}:${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}@postgres:5432/${VANE_PG_DB:-vane}
      VANE_ADMIN_TOKEN: ${VANE_ADMIN_TOKEN:?set VANE_ADMIN_TOKEN in .env}
```

**证据锚点 B**：[docker-compose.yml:61](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/docker-compose.yml#L61) :: `services.postgres.environment`。

```yaml
      POSTGRES_USER: ${VANE_PG_USER:-vane}
      POSTGRES_PASSWORD: ${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}
```

**现状与触发**：[官方 PostgreSQL 镜像说明](https://raw.githubusercontent.com/docker-library/docs/master/postgres/README.md) 的 `POSTGRES_USER` 契约明确：在空卷首次初始化时，该变量指定的用户具有 superuser 权限。应用连接复用同一角色，默认没有把数据库初始化身份和长期运行身份分开。[fnOS Compose](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/deploy/fnos/compose.yaml#L21) 也复用固定的 `vane` 初始化角色。

**风险**：若应用进程失陷或发生任意 SQL 执行，数据库影响面超出 Vane 所需的库内权限。数据库没有向宿主发布端口，减少了直接网络暴露，但不改变应用已拥有的权限。

**边界与建议**：本轮没有发现或证明 SQL 注入、容器逃逸，也没有连接实例检查实际角色；既有卷若人工降权则需按实际权限判定。部署治理可分离初始化、迁移和运行角色，核对启动自动迁移与备份恢复所需权限；不能直接撤权导致已有升级流程失效。配置项宜以 `manual-verify` 核验新卷初始化及已有卷升级。

### GPT-L1-05 · P2 · 根 Compose 把原始数据库密码直接拼入 URI，合法密码可能导致启动失败

**证据锚点 A**：[docker-compose.yml:20](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/docker-compose.yml#L20) :: `services.vane.environment.VANE_DATABASE_URL`。

```yaml
      VANE_DATABASE_URL: postgres://${VANE_PG_USER:-vane}:${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}@postgres:5432/${VANE_PG_DB:-vane}
      VANE_ADMIN_TOKEN: ${VANE_ADMIN_TOKEN:?set VANE_ADMIN_TOKEN in .env}
```

**证据锚点 B**：[docker-compose.yml:61](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/docker-compose.yml#L61) :: `services.postgres.environment`。

```yaml
      POSTGRES_USER: ${VANE_PG_USER:-vane}
      POSTGRES_PASSWORD: ${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}
```

连接串直接插值原始 `${VANE_PG_PASSWORD}`，没有 userinfo 编码步骤；数据库端则将相同变量作为原始密码。

**现状与触发**：管理员为根 Compose 手工设置含 URI 结构字符的密码，例如合成值 `a#b`。该值作为 PostgreSQL 密码合法，但直接放入 `postgres://user:password@host/db` 会改变 URL 的结构，而不再表示同一个原始密码。`${VAR:?…}` 仅验证非空。

**风险**：特定密码取值导致数据库正常初始化而 Vane 连接串解析或认证失败；把同一环境变量替换成百分号编码值也无法通用解决，因为 PostgreSQL 初始化又会把编码文本当作密码。

**边界与建议**：只针对根 Compose 的手工配置场景；没有读取真实密码，没有证明 URI 安全字符组成的密码会失败，也没有审阅 fnOS 密码生成器。建议分别处理原始密码与完整编码连接串，或采用可靠的结构化构造方式，并覆盖 `#`、`/`、`%` 等取值；不得把真实连接串输出到校验日志。本轮为静态协议/配置判断，未启动数据库或运行 SQLx 连接复现。

## 3. 已核验的正向边界

- **依赖 DAG**：六 crate 生产依赖符合 [项目规范](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/AGENTS.md#L10)。没有据测试自引用判定生产循环依赖。
- **统一装配**：[app.rs:277](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/app.rs#L277) :: `App::bootstrap_inner` 创建共享 `PgLockManager`、`QuotaGovernor`、`TokenOrchestrator`，同步和播放共用；没有为每个 proxy 单建网盘配额器。连接数与锁准入的实际调度仍留待链路审计。
- **派生路由的一致性**：[app.rs:617](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/app.rs#L617) :: `load_server_snapshot` 在只读 REPEATABLE READ 事务中读取修订、任务、绑定与实例；[lib.rs:244](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/src/lib.rs#L244) :: `ProxyState::set_snapshot_versioned` 同时发布策略和表，拒绝低修订覆盖。这里确认结构，不宣称覆盖全部并发时序。
- **先校验再命中 CDN 缓存**：[resolver.rs:436](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/resolver.rs#L436) :: `DirectLinkResolver::resolve` 先查询受管文件、判定跨账号歧义并检查账号 ACTIVE，再读取链接缓存。未见“仅凭播放键缓存绕过上述检查”的宏观捷径。
- **删除入口收窄**：[pipeline.rs:1887](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs#L1887) :: `RunCtx::execute` 在列举暂停、鉴权中止或失败目录非零时提前返回，物化中断也阻断删除；只对 FULL 调用删除模块。具体作用域、预算、审批、落盘和取消竞态未在 L1 完整证明。
- **领域封装**：[entity.rs:978](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-core/src/entity.rs#L978) :: `MediaFile` 字段私有；`begin_write` 经 `rehydrate`，后者检查视频播放键、相对路径、状态/路径组合与版本。仓储集合转换经 `TryFrom`；本轮未逐一审阅所有行映射。
- **工程门禁与观测**：[CI](<../../../.github/workflows/ci.yml>) 声明 Rust、前端、部署工具、DAG 与独立 PG 18 ignored 测试；[Dockerfile](<../../../Dockerfile>) 使用非 root 运行及二进制健康检查。项目已有指标、健康检查和脱敏日志契约，本轮没有认定全局观测缺失，也没有将历史验收或 CI 声明当作本轮实测。

## 4. 覆盖、验证与暂缓项

### 4.1 本轮读取预算

深入审阅共 **13 个不同 Rust 源码文件**，集中于声明及相关函数，没有逐个通读全部内联测试。配置/清单/设计文档单列，子任务未读取额外业务源码。

1. [app.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/app.rs)
2. [server/lib.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/lib.rs)
3. [token.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs)
4. [resolver.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/resolver.rs)
5. [sidecar.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/sidecar.rs)
6. [main.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/main.rs)
7. [proxy/lib.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/src/lib.rs)
8. [proxy.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/src/proxy.rs)
9. [pipeline.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs)
10. [materialize.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs)
11. [media_files.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/media_files.rs)
12. [sync_runs.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/repos/sync_runs.rs)
13. [entity.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-core/src/entity.rs)

补充读取了根规范、架构和数据库相关章节、根与六 crate 清单、Web 清单、工具链、CI、镜像与两份部署 Compose。没有读取本地环境/密钥、数据目录、依赖源码、锁文件、构建产物或其他厂商报告。

### 4.2 验证范围

本轮执行仓库位置、HEAD 与工作区状态确认，完成源码/配置静态核验及报告锚点、链接检查。复用 L0 的既有检查记录，不把它算成本轮重跑。仅新增审计文档，依 [文档变更门禁](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/AGENTS.md#L32) 没有执行 Cargo fmt/clippy/test、前端构建、真实 PG、网盘调用、镜像启动或负载/故障注入测试；不对依赖漏洞或历史密钥作无问题保证。

起始工作树已有以下修改，均不属于本轮修复：

```text
 M .gitignore
 M crates/vane-server/src/logs.rs
 M docs/architecture.md
 M docs/operations-p2.md
 M docs/roadmap-0.4.md
 M web/dist/assets/app.css
 M web/dist/assets/app.js
 M web/src/api/types.ts
 M web/src/main.tsx
 M web/src/pages/Diagnostics.tsx
 M web/src/pages/LogsPage.tsx
 M web/tests/console.test.mjs
?? crates/vane-server/src/logs/playback.rs
?? crates/vane-server/src/logs/playback/
?? docs/audit/
?? docs/competitive-analysis-2026-12.md
?? docs/playback-diagnostics.md
?? web/src/pages/PlaybackFailuresPage.tsx
```

### 4.3 Deferred（不作为本轮发现，也不自动进入后续问题清单）

- 依赖/镜像的在线漏洞与供应链审查未执行，不能仅据版本较新就推断安全，也没有许可证白名单治理需求。
- Web 交互与新增播放诊断实现、全部管理员端点、协议响应脱敏没有逐项覆盖；L1 对观测只检查结构和既有契约。
- 多 core 的分布式配额协调是明确的后续范围，单 core 的可用性权衡不另报为现阶段缺陷。

## 5. Handoff（给下一会话 L2）

以下 **5 条**为核心链路交接，不进入实现修复；没有计划重写或废弃的模块需要在本轮排除。下一会话遵守新的 15 个源码文件预算，按风险排序选择切片；若预算不足，应写 PARTIAL 后继续交接，不能因覆盖预算省略风险边界。

### H1 · 客户端鉴权 → 当前任务作用域 → 302，以及撤权传播

- **入口锚点**：[proxy.rs:233](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-proxy/src/proxy.rs#L233) :: `handle` / `intercept`；[sidecar.rs:772](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/sidecar.rs#L772) :: `SnapshotSync::poll_inner`。
- **追踪**：用户令牌预言机、任务映射与空作用域拒绝 → `RemoteLinkResolver::resolve_inner` → core `resolve` → `DirectLinkResolver::resolve` → `resolve_candidates`。
- **优先问题**：GPT-L1-02；同时核查快照替换、请求持有旧表、缓存命名空间与严格/共享内部 resolver 边界。授权失败、未知来源及跨账号歧义都必须拒绝，不扩大作用域。
- **应验证**：只让 snapshot 持续失败、resolve 与媒体上游保持可用；撤销绑定/停用实例后，旧 proxy 的 302 是否受明确期限约束。新快照成功、全 core 不可达与健康摘流分别作对照。

### H2 · 授权/刷新 → 身份与版本校验 → 双凭据持久化 → 重启恢复

- **入口锚点**：[token.rs:182](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/token.rs#L182) :: `TokenOrchestrator::load_stored`；`refresh_locked` / `persist` / `try_persist_pending`。
- **追踪**：共享编排器 → 账号刷新锁 → 事务外网盘调用 → CredentialStore CAS → pending 处理；需要时衔接 [双凭据会话](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/combined_auth.rs) 与 [行级凭据存储](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-db/src/credential_store.rs)，本轮未深入这两个文件。
- **优先问题**：GPT-L1-01；验证刷新、重新授权和 Cookie 身份/generation 之间的并发，明确成功响应、持久保存与可恢复性的不同时间点。
- **应验证**：CAS 冲突、写库持续失败、调用者取消、停机宽限期届满及进程重建；日志/恢复记录不可包含明文凭据。

### H3 · 手动范围 FULL / 精确修复 → 物化意向 → 删除门控与审批

- **入口锚点**：[pipeline.rs:1312](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs#L1312) :: `SyncEngine::run_scoped_full`；[pipeline.rs:1887](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/pipeline.rs#L1887) :: `RunCtx::execute`；[materialize.rs:100](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs#L100) :: `run`。
- **追踪**：显式范围与持久断点 → 页事务 → WRITING/MOVING 恢复 → 仅 FULL 缺失计数 → [删除模块](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/deletes.rs) / [审批模块](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/approval.rs) → [文件操作原语](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/fsops.rs) 与任务锁；后三者本轮未深入。
- **必须保持**：范围外不删、失败页不删、部分模式不推进缺失、预算与审批版本一致、非托管文件不覆盖/删除；任务 future 取消后已开始的 blocking 操作仍受同一任务锁保护。
- **应验证**：列举或元数据取链中断、FULL 暂停后恢复、意向落盘与 DB 提交间崩溃、审批后文件重现，以及受管路径被外部替换时的处理。

### H4 · Cookie 事件采集 → generation 队列 → 有界目录复核 → 运行收尾

- **入口定位**：[events.rs](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/events.rs) :: `EventService`（组合根引用已确认，方法与细节留待 L2）；契约见 [事件同步范围](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#L243) 和 [数据库队列版本](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md#L458)。
- **追踪**：完整/部分事件快照 → 任务提示合并 → 持久 EVENT 批次 → 上述同步引擎 → 仅匹配受理 generation 的确认；核对 AccountEvents 与 SyncTask 锁、队列关联和取消。
- **必须保持**：截断历史不代表删除，事件删除提示不进入物理删除；任务根事件不展开全树；旧批次不能清除新提示。
- **应验证**：相同事件字段变化、Cookie 轮换、覆盖缺口、运行关联前后崩溃和后台锁/事件批次容量耗尽。该链路在本轮仅完成文档和装配识别，不作实现安全结论。

### H5 · 部署引导 → 数据库连接/权限 → 后台并发 → 大任务物化容量

- **入口锚点**：[docker-compose.yml:20](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/docker-compose.yml#L20) :: `services.vane.environment`；[app.rs:277](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-server/src/app.rs#L277) :: `App::bootstrap_inner`；[materialize.rs:100](https://github.com/JuneRat/vane/blob/1149771a746b60ab91fdc4ec07685adafc40a3b8/crates/vane-sync/src/materialize.rs#L100) :: `run`。
- **追踪**：原始密码与连接串 → 初始化/迁移/运行身份 → 查询和锁准入 → staging、live 实体与全任务路径集合。
- **优先问题**：GPT-L1-03/04/05；先离线核对解析与权限契约，再确定独立环境中的容量测量方案，不访问现有生产库或真实网盘。
- **应验证**：URI 保留字符密码、新卷与旧卷角色权限、自动迁移兼容、只修少量文件时的任务规模放大，以及并发运行内存峰值；不得用手动操作的 try-lock 拒绝代替对后台总体资源的判断。

**阶段交接**：L1 完成。请新开会话，使用 `开始分层审计 vendor=gpt` 再次触发以进入 L2。本会话不推进 L2/L3、裁决或修复。

STATUS: COMPLETE
