# Vane 架构详细基线（重设计前）

> 本页从原架构主文档迁入，保留重设计前的精确契约和章节锚点。概要见[现有架构](../architecture.md)，当前开发规则见 [AGENTS.md](../../AGENTS.md)。
>
> **原型重设计（2026-12-08）**：用户已明确解除旧内部设计兼容和固定六 Crate 的约束。目标及实施顺序见[原型架构重设计](../prototype-architecture-redesign.md)，本地实现进度见[项目状态](../status.md)。本页保留重设计前契约与模块定位；R3 新媒体边界见[media 集成](../media-integration.md)，旧模块划分不约束当前开发。
>
> **Webhook 替换（2026-12-08）**：本地原型已退役旧共享密钥入口（固定 410），`deploy/trigger_path.py` 已使用任务专用持久请求契约。下文旧端点、密钥和暂停优先级仅描述重设计前版本；当前步骤见[接入迁移](../ecosystem-triggers.md#旧接口接入)。
>
> **阶段标签的含义**：Phase 1/2/3 标记保留功能的引入背景；历史“预留”“可选”措辞不单独证明当前实现状态。历史内部写法与六 Crate 分层是旧实现参考，不是新架构的硬约束。

---

## 1. 架构总览、当前选型与 Workspace 结构

### 1.1 运行形态与核心链路

- **运行形态**：单二进制，默认模块化单体（`vane [all]`）；0.3.0 同时提供 `vane core` + `vane proxy` 无状态 Sidecar（单 core + 多 proxy，见 §9）。代理取链仅依赖 `LinkResolver` Trait，继续保持同一仓库和 Crate DAG。
- **核心链路**：网盘文件（Phase 1 聚焦 **115 OpenAPI**）→ 本地生成极简 `.strm` 并增量下载小体积元数据（字幕/NFO/图片）→ 原生支持**多个 Emby（4.8.x / 4.9.x，Wave 0 实测基线 4.9.5.0）隔离挂载**（**Jellyfin 10.9+/10.10+** 标准兼容端点尽力兼容）→ Direct Play 时在通过客户端用户鉴权后单跳 `302` 直拉网盘 CDN（NAS 零视频流量）；转码时透明回源保留媒体服务器原生转码能力。

### 1.2 当前选型（含兼容范围与选型理由）

| 领域 | 当前选型与兼容范围 | 选型理由 |
| --- | --- | --- |
| 语言与测试 | Rust Edition 2024（`rust-toolchain.toml`）、`Tokio` 1.x、`thiserror` 2.x、`anyhow`（仅入口）、`wiremock`（HTTP Mock dev-dep） | 静态零运行时依赖、低内存占用适合 NAS；离线可重复验证 115/Emby 协议边界 |
| Web / 代理 | `Axum 0.8`、`Hyper 1.x`、`Tower`、`tokio-tungstenite` | 原生 `{param}` 路由、成熟异步流式反代与 WebSocket 透传 |
| 出站 HTTP | `reqwest 0.12`（`default-features = false`，显式启用 `rustls-tls-webpki-roots`、`json`、`stream`；`redirect::Policy::none()`） | 禁用 `default-tls` 不链接系统 OpenSSL 动态库，静态构建友好；禁用自动跳转便于精确校验 302 |
| 数据库 | `SQLx` 0.8（运行时 `query`/`FromRow`）+ **PostgreSQL 18** | 原生 `uuidv7()`、覆盖部分索引、`UNNEST` 批量 upsert、稳定并发写入与 Advisory Lock |
| 并发与缓存 | `moka`（`future` + `Expiry`）、`governor`（GCRA）、`arc-swap` | 细粒度动态 TTL、低开销限速与无锁配置热切换 |
| 安全与文件 | `chacha20poly1305`、`argon2`、`blake3`、`tempfile`、`rustix`（或 `cap-std`）、`unicode-normalization` | 现代 AEAD/KDF/高速哈希、安全非覆盖文件原语（`NOREPLACE` / `dirfd` + `O_NOFOLLOW`）与文件名规范化 |
| 可观测性 | `tracing` 结构化日志；`/healthz`（Phase 1）；Prometheus `/metrics`（`[Phase 2]`） | 低成本结构化诊断，Phase 2 平滑接入指标监控 |
| 部署与前端 | Phase 1 运行基线为 **Linux（内核 ≥ 3.15，Docker / NAS）**；Docker Compose（`vane` 镜像 + `postgres:18-alpine` 内网桥接，PG 18 卷挂 `/var/lib/postgresql`）；多阶段 `Dockerfile`：`rust:1-bookworm` 按 `rust-toolchain.toml` 自动安装固定工具链并以 `--locked --release` 构建，运行时 `debian:bookworm-slim`（rustls/webpki 根证书，无系统 OpenSSL 依赖），非 root 用户、`HEALTHCHECK` 调用 `vane healthcheck`；`[Phase 2]` 可选 `React + TS + Vite` 嵌入 SPA | 保障 `RENAME_NOREPLACE` 等内核原子非覆盖能力；单栈轻量部署，不暴露 `5432` |

### 1.3 6-Crate Workspace 结构与工程落地配置

预构建 `linux/amd64` / `linux/arm64` 镜像发布及免源码安装包见 [镜像部署指南](../deploy-images.md)。镜像包从既有 Compose 生成，保留 PostgreSQL 18、一次性 migrate 和维护/运行双身份；源码 Compose 仍用于本地构建。

飞牛 Intel NAS 与全新 Emby 的单机 Compose 配置、首次授权和试用步骤见 [飞牛部署指南](../deploy-fnos.md)。该方案共置 Vane、PostgreSQL 和 Emby，容器间使用服务名访问，媒体目录同路径共享；默认仅在 NAS 指定局域网地址发布管理和播放入口。

以下为重设计前的六 Crate 结构及其原依赖门禁背景，用于定位既有实现；当前依赖原则以 [AGENTS.md](../../AGENTS.md) §2 为准：

```text
vane/
├── Cargo.toml                  # 虚拟 Workspace（resolver = "3"）、[workspace.lints.rust/clippy]；各成员 Crate 显式声明 [lints] workspace = true
├── rust-toolchain.toml         # 固定 Rust Edition 2024 工具链版本
├── clippy.toml                 # allow-unwrap-in-tests / allow-expect-in-tests
├── docs/
│   ├── architecture.md
│   └── database.md
├── crates/
│   ├── vane-core/              # 领域实体(字段私有)、状态枚举、CredentialStore 等核心端口 Trait、配置、AEAD 加密、路径清洗、基础限速模型（零 HTTP/DB 耦合）
│   ├── vane-drivers/           # StorageDriver Trait、DriverCapabilities、DriverError、DriverRegistry 及网盘适配器（零 DB 耦合）
│   │   └── src/
│   │       ├── lib.rs
│   │       └── open115/        # 115 开放平台适配器（auth.rs / api.rs / model.rs / error.rs），Phase 1 首发驱动
│   ├── vane-db/                # sqlx::PgPool、migrations/、Row <-> Domain TryFrom 映射、Repository、PgAdvisoryLockGuard 及 CredentialStore 实现

│   ├── vane-sync/              # 同步引擎、有界 BFS 与断点续扫、平铺倒序增量与定点入库（P2-1.3）、非覆盖移动识别、四重删除门控、POSIX 原子落盘、多实例刷库通知
│   │   └── src/                # pipeline.rs（模式感知的 8 步编排 + BFS + 驱动调用状态机）/ bfs.rs（断点）/ incremental.rs（INCREMENTAL：水印早停、path[] 反查与回填、跨根拒绝）/ path_trigger.rs（PATH_TRIGGER：目标定位与有界子树扫描）/ materialize.rs（差分·移动·落盘·纳管）/ deletes.rs（四重门控，仅 FULL）/ approval.rs（审批执行器）/ fsops.rs（dirfd 原语）/ names.rs（分类与粘性命名）/ quota.rs（三通道配额与熔断）/ notify.rs
│   ├── vane-proxy/             # LinkResolver Trait、/p/{driver}/{segment} 解析路由、多 Emby/JF 302 反代与 WS 透传（零 DB/驱动耦合）
│   └── vane-server/            # CLI(vane all / admin)、进程内 LinkResolver 实现、取消安全 Singleflight、Token 刷新编排、Admin API、ArcSwap 热更新与优雅停机
│       └── src/                # lib.rs（AccountDirectory / ManagedLookup 端口 + Pg 实现）/ token.rs（TokenOrchestrator 状态机）/ resolver.rs（DirectLinkResolver + Singleflight）/ admin/（按资源拆分的 Admin API + trigger-path Webhook）/ scheduler.rs（双 Cron 调度）/ webhook.rs（Webhook 入口限流）/ app.rs（组合根）/ main.rs（CLI 装配）
├── web/                        # [Phase 2] 可选管理前端（React + TS + Vite）
└── docker-compose.yml          # vane + postgres:18-alpine
```

- **Rust 工具链与 Lint 机械化落地**：虚拟 Workspace 显式声明 `resolver = "3"`；`rust-toolchain.toml` 固定 Edition 2024 工具链；`[workspace.lints.rust]` 配置 `unsafe_code = "forbid"`，`[workspace.lints.clippy]` 配置 `unwrap_used = "deny"`、`expect_used = "deny"` 并经 `clippy.toml` 仅对测试放行；**每个成员 Crate 必须显式声明 `[lints] workspace = true`**。
- **命名约定**：115 开放平台适配器在代码中一律为标识符 `open115`（模块 `vane-drivers/src/open115/`、枚举变体 `DriverKind::Open115`、commit scope `open115`——Rust 标识符不能以数字开头）；而 `.strm` 路径段、`driver_kind`、Admin API 路径段与 CLI 子命令等**线上字符串一律用规范驱动短名 `115`**（`DriverKind::Open115.as_str() == "115"`）。
- **核心类型与错误处理约定**：库 Crate 使用 `thiserror` 暴露类型化错误，`anyhow` 仅限 `vane-server` 入口/CLI 边界；`vane-core` 领域实体字段保持私有，新建走受检构造函数、DB 还原统一经参数结构体 `rehydrate(Params)`；网盘 19 位 `file_id` 全链路按 `String` 处理（禁用 `f64`/JS Number）；自定义 `SecretString` 覆写 `Debug`/`Display` 恒输出 `[REDACTED]`。

---

## 2. 规范 `.strm` 格式与 `/p/` 路由设计

`.strm` 仅写入长期稳定、**纯 ASCII、无 BOM、无尾随换行**的单行内部解析 URL（确保字节一致性比对稳定）：

```text
http://<internal_host>:19798/p/{driver}/{play_key}.{ext}
```

示例：`http://vane.lan:19798/p/115/dtctprlmfkl4exiok.mkv`

- **`/p/` 命名空间**：用于代理层在 `PlaybackInfo` URL 中 O(1) 零误判识别 Vane 托管 `.strm`，并在共置或前置反代场景下精确暴露最小路径面。
- **严格字符正则校验**（写盘前与解析入口双端校验，杜绝中文百分号编码与 `ffmpeg` 参数注入 CWE-88）：
  - `{driver}`：`^[a-z0-9]{1,16}$`（如 `115`，未来 `123`、`ali`、`openlist`），按路径天然隔离跨网盘命名空间。
  - `{play_key}`：`^[A-Za-z0-9_-]{1,128}$`（**严禁包含点号 `.`、斜杠与空白字符**）。
    - 115 直接使用原生 `pick_code`；
    - `[Phase 3]` 路径型兜底驱动（如 OpenList）使用 16 字节 BLAKE3 的 Base62 短哈希，**哈希输入必须包含账号/任务命名空间**（如 `account_id + ":" + normalized_path`）以杜绝跨账号同路径碰撞。
  - `{ext}`：`^[a-z0-9]{1,8}$`（源视频真实小写扩展名，如 `mkv`、`mp4`、`iso`），仅向 Infuse/Kodi/`ffprobe`/Emby 提供封装格式线索（尤其是 `.iso` 蓝光原盘）。
- **`115` `pick_code` 基础结论（Wave 0 实测已核实）**：
  1. 远端移动/重命名后 `pick_code` 保持不变（实测：同一文件复制→移动→改名三次列举 `pc` 完全一致），"移动/清空重扫零覆写 `.strm`"的前提成立；
  2. `pick_code` 结构为「前缀(1–2 位：目录 `fa`–`fe`、文件 `a`–`e`) + 加密的 `file_id` 36 进制(12–13 位) + 用户相关后缀(4 位)」，字符集 `[0-9a-z]`，中段可确定性解码回全局唯一的 `file_id`，因此跨账号碰撞在结构上不可能发生；复制文件会产生新 `file_id`/新 `pick_code`（同 `sha1`）。**即使如此仍绝不靠排序猜测**——无法唯一确定归属账号时强制 fail-closed 拒绝取链并告警（见 [database.md](database-baseline.md) §3.2），作为纵深防御保留。
- **服务端解析兼容**：Axum 路由 `/p/{driver}/{segment}` 不依赖扩展名，先用字面切割再按正则校验 `play_key` 与可选 `ext`：
  ```rust
  let play_key = segment.split_once('.').map_or(segment, |(key, _)| key);
  ```

---

## 3. 多 Emby / Jellyfin 隔离、用户鉴权与 302 反向代理

### 3.1 端口物理隔离与信任边界

- **`:8097`（支持多端口监听）**：面向客户端的 Emby/Jellyfin 反代入口，按以下确定性优先级匹配 `media_server_id`：**`Host` 精确匹配 → 同端口显式兜底实例（`route_host IS NULL`）→ 默认拒绝（返回 `404` / `421`）**，并执行**实例任务作用域隔离**与**客户端用户鉴权**。
- **`:19798`**：内部 `/p/` 解析入口，默认仅绑定内网/回环供媒体服务器 `ffmpeg`/`ffprobe` 访问，校验目标文件为 ACTIVE。根 Compose 的宿主发布由独立 `VANE_RESOLVER_BIND_ADDR` 控制，默认 `127.0.0.1`；`VANE_BIND_ADDR` 只控制 8097。远端媒体服务器须显式选择 NAS 私网接口并与 `VANE_INTERNAL_BASE` 对齐，见 [升级说明](../upgrade-0.4.md)。`resolver_isolation_mode` / `VANE_RESOLVER_ISOLATION_MODE` / `--resolver-isolation-mode` 为 `shared | strict`，默认 `shared` 兼容既有部署，非法值启动或重载报错。`SIGHUP` 对下一请求生效，失败保留旧策略。共享内网模式传 `allowed_tasks=None`，仍执行跨账号 fail-closed；共享入口无客户端用户鉴权，严禁经公网反代暴露。Emby 4.9.5 的 PlaybackInfo 会向任意已登录用户泄露内部 URL，因此真实多租户部署应启用严格模式。
  - 严格模式仅从已启用且通过领域还原的实例中选择：请求 Host 去端口、小写后精确匹配 `resolver_host`；命中实例同时配置非空 `resolver_allow_cidrs` 时还须 ClientIp 命中任一 CIDR，失败立即 404。Host 无匹配时按 ClientIp 匹配非空 CIDR 的实例，恰好一个匹配才能收窄到其 `allowed_tasks`；零匹配、重叠歧义、空绑定及未授权文件均 404，不回落 shared。ClientIp 沿用 `trusted_proxy_hops`，IPv4-mapped IPv6 按 IPv4 规范化；重复或非法 Host 拒绝。
  - `media_servers.resolver_host` 是无端口的内部 Host（小写、可空、部分唯一）；`resolver_allow_cidrs` 为合法 IPv4/IPv6 CIDR 数组，默认 `[]`，保存时取网络地址，映射 IPv6 CIDR 要求前缀 ≥96 并转换为 IPv4。Admin POST/PATCH/GET 和管理台支持这两项；重名 Host 409、非法 CIDR/Host 400；PATCH 省略保持，Host null 清空，CIDR [] 清空。`.strm` 的固定 `/p/{driver}/{play_key}.{ext}` 格式保持；1:N 库共享可给各实例不同来源 CIDR，或不同 resolver_host 配合 `internal_base_aliases`。仅 Host 的配置依赖部署网络控制来源；同时配置 CIDR 能防止其他来源伪造 Host。
- **`:19799`**：控制面 Admin API（Phase 1 提供 `/healthz` 与引导管理接口；`[Phase 2]` 补充 `/metrics`；强制鉴权，见 §7）。

### 3.2 多实例管理与双层授权契约（不可绕过）

1. **多实例绑定与路由**：`media_servers` 为数据库动态实体，经 `task_media_servers`（M:N）同时支撑 **1:1 严格媒体库隔离**与 **1:N 公共库复用**；同时支持**多域名 `Host` 路由**（`ArcSwap` 无锁热生效）与**多端口监听**。
2. **层 1 — 实例作用域硬隔离**：`vane-proxy` 通过内存 `ArcSwap` 持有由 `vane-server` 同步的 `media_server_id -> Arc<HashSet<TaskId>>`。`:8097` 代理层拦截播放前将其作为 `allowed_tasks` 传入 `LinkResolver`，由 `vane-server` 侧查库确认文件归属 `task_id` 位于授权集合内且 `status = 'ACTIVE'`；未入库或越权一律返回 `404`。
3. **层 2 — 客户端用户身份与项目权限校验（强不变量）**：
   - **每次返回 302 CDN 直链前，必须验证当前请求客户端的身份及对该 `item_id` 的访问权限**；共享映射缓存只保存 `item/media_source -> /p/...` 的只读路径映射，**绝不可代替用户鉴权**。
   - **凭证提取**：从客户端请求提取用户令牌（`api_key` / `X-Emby-Token` / `X-MediaBrowser-Token` / `Authorization` 或 `X-Emby-Authorization` 中的 `Token`）。缺少有效客户端凭证的播放请求**由 Vane 直接返回 `401`——既不 302 也绝不透传**（透传会让 Jellyfin 10.10.7 把匿名流中继出去），且该判定先于转码透传与 `head_passthrough` 的任何分流。
    - **上游鉴权校验与回填（Wave 0 Emby 4.9.5 实测确定）**：
      - 映射缓存未命中、或当前客户端令牌未通过近期权限校验时，**必须携带客户端自身令牌**回源校验该用户对目标 `item_id` 的访问权限；校验不通过时原样转发上游的拒绝状态（`401`/`403`/`404`）或返回 `404`/`502`，**且绝不透传该流请求本身**（Emby 4.9.5 的 `/stream` 不做库权限校验，透传等于绕过层 2），严禁发放 302。
      - **权限校验端点按方言选择（P2-0.2 实测，每种方言只有一个端点真正按库权限求值）**：Emby 用 `GET /emby/Items?Ids={item_id}&Fields=Path,MediaSources`；Jellyfin 10.10+ 改用**单条** `GET /Items/{item_id}?Fields=Path,MediaSources`（返回条目对象即有权、`404` 即无权）。两者都携带客户端自身令牌（`api_key` 查询参数或 `Authorization: MediaBrowser Token="…"` 头均可），但**有权判定各按方言、响应解析严格按实例方言进行而不按响应体形状猜测**：Emby 以 `TotalRecordCount == 1` 且存在 `Items[0]` 为有权、`== 0` 为无权（实测对无权库条目返回 200 + 0，对有权库条目返回 1）；Jellyfin 以单条端点 `2xx` 且 `Id` 为非空字符串为有权、`404` 为无权（`{"Id": null}` / `{"Id": ""}` 之类的半错误体一律按无权处理）。该响应同时给出 `Item.Path`（`.strm` 文件系统路径，经 `path_prefix_map` 反推唯一 `task_id`）与 `MediaSources[].Path`（`/p/` URL），**鉴权与映射一次调用完成**；正控（受限用户对其可见库条目）已验证返回 1 / 返回条目。**Jellyfin 10.10.7 的 `GET /Items?Ids=`（含 `UserId=` 与 `/Users/{uid}/Items?Ids=`）对无库权限的用户照样返回该条目（`TotalRecordCount 1`），绝不可用作预言机**——P2-0.2 实测据此放行曾让无权用户拿到 302，现已改为单条端点。
      - **以下端点在 Emby 4.9.5 上不做库权限校验，对无权用户照样返回 MediaSources，严禁用作鉴权依据**：`/Users/{userId}/Items/{id}`（Jellyfin 10.10.7 上该端点会 404，但两方言下都不要用）、`/Items/{id}/PlaybackInfo`（GET/POST，带或不带 `UserId`）、`/Videos/{id}/stream`、`/Videos/{id}/master.m3u8`（实测对无权用户直接返回 HLS 播放列表）。Emby 4.9.5 **没有** `GET /Items/{id}` 裸路由（管理员亦 404）、也没有 `/Items/{id}/Download`、`/Items/{id}/File`——所以 Emby 的预言机只能用 `Items?Ids=`，而 Jellyfin 恰恰相反。另：`UserId` 查询参数会让请求**按该用户权限求值**（管理员 Key + `UserId=<受限用户>` 亦返回 0），但 Vane 不可信任客户端自报的 `UserId`，始终只用客户端自身令牌。
      - 可选维护**按用户令牌严格隔离的极短 TTL 鉴权缓存**（如 30–60 秒，Key 必须包含 `(media_server_id, blake3(client_token), item_id)`，严禁跨用户共享），以吸收播放拖动时的密集 Range 请求；任何非 `2xx` 上游响应与 `TotalRecordCount == 0` 的判定均不缓存为"有权"。
   - **服务器 Admin API Key 边界**：`media_servers` 中保存的管理员 API Key **仅限后台运维操作（如 `vane-sync` 刷库通知）使用，严禁用于代替客户端完成播放鉴权或回填敏感播放路径**。

### 3.3 `LinkResolver` 契约与端点路由策略

2026-12-04 P1 增加客户端/UA、认证用户与 CIDR 播放分流及可选 CDN base 改写，双层鉴权之后才应用。配置、业务边界与客户端协议/真机验证矩阵见 [日常使用增强](../operations-p1.md#播放分流与网络适配)。

2026-12-04 补充[脱敏播放访问日志](../operations-p2.md#脱敏播放访问日志)：代理在响应头就绪时输出 `playback_access`，记录固定分流/失败分类、HTTP 状态、耗时与可确定的实例/任务 UUID。通过进程内响应扩展传递观测结果，不修改响应头/正文、鉴权或计数口径；不记录凭据、路径、签名直链与原始错误，不为观测新增 DB 或网络查询。普通 API、字幕和流分片不输出逐请求日志。

> Jellyfin 网页端适配（2026-12-03）：对已识别的托管 HTTP 直播放源，`PlaybackInfo` 将客户端协议标记为 `File`，让 Jellyfin Web 构造携带用户令牌的同源媒体流请求，避免直接访问 Docker 内部 URL。详见 [实测记录与修复边界](../jellyfin-web-playback.md)。内部解析 302 成功不代表浏览器直播放验收通过。

- **`LinkResolver` 契约（保持 `vane-proxy` 零 DB/驱动耦合）**：
  - `vane-proxy` 定义 `LinkResolver` Trait，请求流为：`客户端请求 → 匹配 media_server → 层 2 用户鉴权与 MediaSource 解析 → 提取 (driver, play_key) → 调用 LinkResolver::resolve(ResolveRequest { driver, play_key, allowed_tasks, user_agent, client_ip, class }) → 302`。`class`（`vane_core::enums::QuotaClass`）是代理给出的配额类别提示：`:8097` 恒为 `P0`；`:19798` 按 `ActivePlaybackWindow`（`ProxyState::playback()`，TTL `active_playback_ttl`）判定活跃 → `P0`、否则 → `P2`；governor 拒绝（3 s 排队超时或熔断打开）统一映射 `503`。
  - `:8097` 优先利用上游项目路径经 `media_servers.path_prefix_map` 反推唯一 `task_id`（收窄 `allowed_tasks` 为单任务集合），无法反推时传入该实例的全部授权 `server_tasks`；`:19798` 共享内网模式传入 `allowed_tasks = None`（严格模式传唯一实例的授权任务集合）。`vane-server` 侧的进程内实现负责 `vane-db` 校验（跨账号多命中直接拒绝取链，不靠排序猜账号）、`moka` + Singleflight 与 `vane-drivers` 取链。
- **代理层落地约定（T1.4）**：`vane-proxy` 以 `ServerTable`（`ArcSwap`）承载每个实例的 `route_host`/`listen_port`、上游、`allowed_tasks`（作用域）、**全部任务根**（用于反推）与 `path_prefix_map`；任务反推在全部任务根中按组件前缀取**唯一**匹配（多个匹配即不收窄），再对 `allowed_tasks` 做成员检查——反推出的任务不在作用域内 → `404`，无 `path_prefix_map` 命中时上游路径视为宿主路径。**监听端口**由每个监听器经 `proxy_router(listen_port)` 以 `Extension<LocalPort>` 静态注入（`ConnectInfo` 只是客户端 `ip:临时端口`，**绝不**用于路由），同端口兜底以监听端口为准、`Host` 中的端口不能把请求路由到其他监听器上的实例。层 2 鉴权缓存值为"已授权 + 反推任务"，预言机判定无权（Emby `TotalRecordCount == 0`、Jellyfin 单条端点 `404`）→ `404`；预言机路径按实例方言选择（Emby `GET /emby/Items?Ids={id}`、Jellyfin `GET /Items/{id}`，后者无 `/emby` 前缀）；**预言机拒绝客户端令牌（401/403/404）时原样转发拒绝状态，传输失败 → `502`，绝不透传流请求**（Emby 4.9.5 `/stream` 不做库权限校验，透传即绕过层 2）；令牌含无法进入头部的控制字符 → `401`。映射缓存值为 `Option<ManagedSource>`：按 `MediaSourceId` 键存放托管源，**显式携带 `MediaSourceId` 时只做精确匹配，绝不回退到默认托管源**（否则多版本电影选本地版本会被 302 到受管版本）；不带 `MediaSourceId` 时使用 `None` 键下的首个托管源；本地文件/外部 `.strm` 的源写入**负条目**，避免本地条目每个 Range 请求都回源预言机。鉴权缓存命中但映射缺失/过期时**再次回源预言机补映射**，托管条目绝不因映射过期退化为 NAS 中转。查询参数名 ASCII 大小写不敏感（`Static`/`static`、`MediaSourceId`/`mediaSourceId`、`api_key`/`ApiKey`），显式 `Static=false` 视为转码透传。`HEAD` 默认与 `GET` 同返 302（`head_passthrough` 可改为透传）；`OPTIONS` 仅对可拦截端点返回 `204` 并反射 `Origin`/`Access-Control-Request-Headers`。`ClientIp` 由 `attach_connection_info` 中间件从连接信息与 `trusted_proxy_hops` 注入；`ProxyState.cfg` 为 `ArcSwap<ProxyConfig>`，`set_config` 使 `internal_bases`/别名、`trusted_proxy_hops`、`head_passthrough` 对下一请求无锁生效（缓存 TTL 在构造时固定）。透传 `PlaybackInfo` 时向上游请求 `Accept-Encoding: identity`（reqwest 不解压，透传客户端的 `gzip` 会让旁路缓存完全失效）；流式透传保留上游 `content-length`（`HEAD` 与本地文件下载依赖）、多值请求头逐值 `append`；所有错误/302 响应以不可失败方式组装，构造失败绝不能退化为 `200`。`Location` 仅接受可见 ASCII（URL 须已百分号编码），IPv4-mapped IPv6 字面量按其对应的 IPv4 地址校验。WebSocket 升级经 `hyper-rustls 0.27` / `rustls 0.23` 的 HTTP/1 客户端透传，支持 `http://` 与 `https://` 上游（`/embywebsocket`、`/socket`），在 `101` 后保持双向管道；非 `101` 状态、头和正文仍流式透传。生产仅使用 webpki 根证书并显式选择 ring provider，不引入系统 OpenSSL。TLS 握手、证书校验或断连统一返回不含上游细节的 `502`；客户端构造错误经 `ProxyInitError` 返回。离线环回测试在运行时生成证书，以测试专用根注入验证 101 双向帧、403 流式响应及无效证书/断连失败，既有明文 WS 测试继续覆盖。`ProxyState::new` 返回 `Result`（上游客户端构建失败直接报错，不回退到会跟随 302 的默认客户端）。
- **兼容范围**：
  - **Phase 1**：以 **Emby 4.8.x / 4.9.x（Wave 0 实测基线 4.9.5.0）** 为完整支持基线；**Jellyfin 10.9+ / 10.10+** 标准兼容端点（请求路径兼容 `/emby` 前缀与无前缀路径——10.10.7 两种前缀都接受；层 2 预言机按实例方言：Emby `/emby/Items?Ids=`、Jellyfin `/Items/{id}`；`X-Emby-Token` / `Authorization: MediaBrowser Token="…"` 鉴权头）。
  - **Jellyfin 10.10.7 实测（P2-0.2，容器 + 同一共享目录）**：`/Videos/{id}/stream?Static=true`、无参数 `stream`、`/Videos/{id}/original`、`/Items/{id}/Download` 经 Vane 均单跳 302（`Download` 在 Jellyfin 上真实存在）；`HEAD /Videos/{id}/stream` 默认同样被拦截返 302（`head_passthrough=false`）；WebSocket `/socket` 升级请求原样透传（无令牌 403、有令牌 101）；HLS `master.m3u8` 必须自带 `PlaySessionId`（缺省 400 / `main.m3u8` 500），转码由 Jellyfin 的 `jellyfin-ffmpeg` 完成，日志可见 `-i "http://<vane>:19798/p/115/…"` 成功取链（其 Matroska 关键帧提取器对 http 路径报 `DirectoryNotFoundException` 噪音但不影响转码）；按库刷新为无前缀的 `POST /Items/{library_id}/Refresh`（Vane 刷库已实测 204）；**服务端到服务端调用必须用真实 API Key**（`POST /Auth/Keys?app=<名>` 创建返回 204 无体，再 `GET /Auth/Keys` 读 `Items[].AccessToken`，该列表 `AppName` 字段才是应用名、`IsActive` 恒为 false 不代表失效）——用户会话令牌（`AuthenticateByName` 的 `AccessToken`）绑定 `DeviceId`，同一 `DeviceId` 再次登录会令旧会话令牌失效（实测 Vane 持有旧会话令牌时刷库被拒 `401 Invalid token`），切勿把它当 API Key 存入 `media_servers`；`Policy.EnabledFolders` 填**库条目 Id**（`GET /Library/MediaFolders` 的 `Id`，`VirtualFolders` 不带 Id）；`POST /Users/New` 必须带 `Content-Type: application/json`（否则 415）；**`/Videos/{id}/stream` 对匿名（无令牌）请求直接 200 并中继媒体字节**——因此 Vane 对无令牌的播放请求直接回 `401` 而不再透传（Emby 自己会 401，Jellyfin 不会）。
  - **`[Phase 2]`**：完善 **Jellyfin 10.10+ / 后续新版**方言差异与按库刷新细分适配。
- **`PlaybackInfo`（`GET`/`POST`）**：
  - 旁路缓存匹配 `{internal_base}/p/`（支持配置历史 `internal_base` 别名）的**原始** `MediaSources` 路径映射（Key 为 `(media_server_id, item_id, media_source_id)`，TTL 10 分钟）。仅当实例方言为 Jellyfin、源路径通过托管 URL 校验、`Protocol = Http` 且 `SupportsDirectPlay = true` 时，将客户端响应的 `Protocol` 改为 `File`。Jellyfin Web 10.10.7 因而构造同源 `/Videos/{item_id}/stream.{Container}?Static=true&mediaSourceId=…&api_key=…`，凭证由客户端自行添加，随后仍须经过现有双层授权与 302 链路。`Path`、源 ID、兼容能力、轨道及 `TranscodingUrl` 保留，`DeviceProfile` 请求原样转发；非托管源、仅转码源与 Emby 响应保持原样。发生改写时移除上游原始表示的 ETag、Last-Modified、Content-MD5 与 Digest，并按新正文重新计算 Content-Length。该适配不开放内部 `/p/`，也不把服务器管理员 API Key 放入响应。
  - `PlaybackInfo` 透传返回 `2xx` 时**仅可**写入上条的只读路径映射缓存；**严禁**据此写入层 2 鉴权缓存——Wave 0 实测该端点不做库权限校验，无权用户同样得到 `200`，若以此放行会直接绕过层 2。层 2 鉴权缓存**只能**由预言机的有权判定（Emby `Items?Ids=` 的 `TotalRecordCount == 1`、Jellyfin `Items/{id}` 的 2xx 条目）写入。
- **映射缓存未命中兜底**：
  - 长视频拖动/重连导致 10 分钟映射过期，或客户端跳过 `PlaybackInfo` 直连流媒体/下载端点时，**使用客户端自身令牌**调用按实例方言选择的预言机端点（Emby `GET /emby/Items?Ids={id}&Fields=Path,MediaSources`、Jellyfin `GET /Items/{id}?Fields=Path,MediaSources`，见 §3.2）——有权判定即同时完成用户鉴权与路径映射回填，严禁直接降级为 NAS 中转大流量视频，亦严禁使用服务器管理员 API Key 或任何不做库权限校验的端点绕过用户鉴权。
- **`/Videos/{id}/(stream|original).*`（`GET`）与 `/Items/{id}/Download`（`GET`/`HEAD`；Emby 4.9.5 上该路由不存在、始终 404，仅 Jellyfin 兼容保留）**：
  - 通过层 1（实例作用域）与层 2（客户端用户鉴权）校验、判定为 Direct Play（`Static=true` 或无转码编解码参数；显式 `Static=false` 一律视为转码）且命中托管 `.strm` 时，进程内调 `LinkResolver` 返回**单跳 `302 Location: <cdn_url>`**；多版本电影显式携带 `MediaSourceId` 时只做精确匹配、不回退默认托管源；渐进式转码、本地盘文件与 LiveTV 透明透传——**转码透传同样以携带客户端令牌为前提**，无令牌一律 `401`，不得借 `Static=false` 或任意转码参数绕过。
- **`/Videos/{id}/(stream|original).*`（`HEAD`）**：
  - 通过鉴权后原生播放器默认返 302；支持针对浏览器跨域/背景音探测配置透传回源。无令牌的 `HEAD`/`GET` 播放请求一律由 Vane 直接 `401`，不透传（Jellyfin 10.10.7 会把匿名流请求中继出去）。
- **`/Videos/{id}/(master|main|live)\.m3u8` 及 `.ts`/`.m4s`/`.mpd`**：
  - **绝对不做 302**，纯透明透传以完整保留媒体服务器转码能力。
- **`OPTIONS` 预检**：
  - 仅对拦截 302 的流媒体端点直接返回 `204` + 合规 CORS 头（按请求反射 `Origin` 并包含 `Authorization`/`X-Emby-Authorization`/`X-Emby-Token`/`Range` 等头）；其余 API 端点透传上游，严禁返回 302。
- **`/embywebsocket`、`/socket`**：
  - 全双工 WebSocket 透传。

---

## 4. `/p/` 直链解析、动态 TTL 缓存与取消安全 Singleflight

1. **缓存跨库复用**：在通过实例作用域（以及 `:8097` 客户端用户鉴权）后，`moka::future::Cache` 使用 `(account_id, play_key, ua_hash, ip_scope)` 作为 Key，允许不同 Emby 的相同播放器复用有效 CDN 直链。
2. **UA 透传（硬约束）**：原样透传播放器 `User-Agent` 调取 115 直链——**Wave 0 实测 CDN 直链与取链时的 UA 严格绑定，换任意 UA（含 `Lavf/*`、浏览器 UA 或无 UA）一律 `403`**，因此 `downurl` 请求的 UA 必须与最终访问 CDN 的客户端 UA 逐字节一致，`:19798` 路径亦须原样透传 `ffprobe`/`ffmpeg` 的 UA；`ua_hash` 取 BLAKE3 前 128 位；`ip_scope` 控制缓存键隔离粒度，默认 `Global`（可按账号切换 `IpFamily` / `ClientIp`）。
3. **动态 Per-Entry TTL**：通过 `moka::policy::Expiry` 计算 `min(cdn_expires_at - now - 5m, 50m)`；**Wave 0 实测 115 直链 URL 的 `t` 查询参数即过期 Unix 秒（= 取链时刻 + 7200s，与 access_token 寿命对齐），`cdn_expires_at` 直接解析 `t`，故单条缓存寿命实际恒为 50 分钟上限**；剩余不足 5 分钟不入缓存；若 `t` 缺失或解析失败，降级采用保守固定 TTL（默认 15 分钟）；**`expire_after_read` 原样返回剩余寿命绝不续期**；错误结果绝不缓存。直链后端为 AliyunOSS，`Accept-Ranges: bytes`，Range 与中段 seek 均返回 `206`。
4. **完整的取消安全 Singleflight**（不依赖 `moka::try_get_with` 的调用方绑定取消语义）：
   - `moka::future::Cache` 仅承担快速读缓存（`get`）与成功写缓存（`insert`），**不把上游 HTTP 逻辑放在可被首个请求 Drop 取消的 `try_get_with` 初始化 Future 中**。
   - 在缓存外层维护独立的内存 Singleflight 协调表（`CacheKey -> InFlightCell`，如 `Mutex<HashMap<CacheKey, watch/broadcast>>`）：
     1. 请求先查 `moka.get(&key)`，命中即返；
     2. 未命中则进入协调表临界区：若已有 `InFlightCell` 直接订阅等待；若无，**在释放临界区及启动新任务前必须再次检查 `moka.get(&key)`（双检锁）**，防止“请求 B 刚查 miss 挂起 → 请求 A 写缓存并移除 `InFlightCell` → 请求 B 重复取链”的交错竞态；确认仍未命中后登记新 `InFlightCell` 并 **`tokio::spawn` 独立后台任务**；
     3. 独立后台任务完整持有「获取 `downurl_qps` 令牌 → 账号级 Token 编排（含刷新与新凭据持久化）→ 上游取链 → 成功时**先 `moka.insert(key, link)` 再移除 `InFlightCell`** → 广播结果给全部订阅者 → 通过 Drop Guard 兜底清理 `InFlightCell`」的全生命周期；播放请求的 10 秒等待超时只结束该请求的等待，不取消取链或 Token 轮换收尾；
     4. 首个调用方若中途断开/取消，仅取消自身对订阅通道的等待，独立后台任务继续完成取链并写入 `moka` 缓存，后续并发或紧随其后的同 Key 请求共享同一次上游调用并命中缓存。
   - **必测不变量**：单元测试必须覆盖 ① 首个请求在取链中途 Drop 取消，后续同 Key 请求仅产生 **1 次**上游调用且最终命中缓存；② 请求 B 初检 miss 后挂起、请求 A 完成写缓存并清理 `InFlightCell`、请求 B 恢复进入临界区二次检查命中缓存，不产生第 2 次上游调用。
5. **重定向安全**：强制校验 `Location` 协议仅限 `http`/`https` 并拦截回环/链路本地地址；响应头附加 `Cache-Control: private, no-store` 与 `Vary: User-Agent`。
6. **落地约定（T3.1，`vane_server::resolver::DirectLinkResolver`）**：
   - 查库经 `ManagedLookup` 端口（生产为 `PgManagedLookup` → `resolve_candidates`），结果先过 `fail_closed_select`：`NotFound` → `404`；`Ambiguous`（≥ 2 个 `account_id`）→ 高优 `error!` 告警并返回 `ResolveError::Ambiguous`（代理映射为 `404`），**绝不**按 `last_seen_at`/`id` 排序猜测；账号非 `ACTIVE` 或驱动族不符 → `404`，不泄露存在性。
   - 缓存 Key `(account_id, play_key, blake3(ua)[..16], ip_scope_key)`，`ip_scope_key` 由 `accounts.ip_scope` 决定（`GLOBAL` → `""`；`IP_FAMILY` → `"4"`/`"6"`；`CLIENT_IP` → 客户端 IP；无 IP 时 `"x"`）。`moka::policy::Expiry` 以**插入时算好的 TTL** 建条：`min(cdn_expires_at − now − 5m, 50m)`，剩余不足 5 分钟**不入缓存**，`expires_at` 缺失 → 15 分钟；`expire_after_read` 原样返回剩余寿命，`expire_after_update` 沿用插入 TTL，读永不续期；错误结果永不缓存。
   - 取链先查 `moka.get`，未命中进入临界区：`tokio::sync::Mutex` 门闩串行化"查协调表 → **二次 `moka.get`** → 登记 `InFlightCell`（`tokio::sync::watch` 通道）"，两个调用者不可能同时成为同一 Key 的发起者；发起者 `tokio::spawn` 独立后台任务（持有 `downurl_qps` 令牌等待、完整 Token 编排及取链），**先 `moka.insert` 再广播结果**，`CellGuard` 在任务结束时移除 cell。每个请求最多等待 10 秒；超时只返回播放错误，不取消后台任务，后续同 Key 请求仍可加入该任务。应用停机由 resolver 任务注册表等待后台收尾，超过统一停机宽限期才中止。
   - 播放取链遇 `429`（或刷新通道冷却中）→ 返回 `RateLimited`（代理映射 `503`）并联动 `set_sync_cooldown` 暂停同账号后台同步。`test-hooks` 特性暴露"初检未命中后、进入临界区前"的异步挂钩，用于确定性复现 §4.4 的交错竞态。

---

## 5. `vane-drivers/src/open115`、限流与熔断

### 5.1 115 OpenAPI 适配器与 Token 原子轮换

2026-12-04 增加[一次扫码双凭据授权](../open115-single-scan-auth.md)：复用 Cookie 登录后在后台确认独立 OpenAPI 设备码，校验同一实际 UID，分别加密并原子保存。新增受保护 `combined-auth` 会话 API；保留仅 OpenAPI 与独立 Cookie 入口。会话捕获全局 App ID，有容量/期限/取消/部分重试边界；已固定 UID 的旧入口同样检查身份和版本。当前 Cookie 会话与实际 App ID 的组合尚待真实手机验收，离线 Mock 不代表协议实测。

- **主机与协议事实（Wave 0 按官方文档实测核实）**：认证走 `passportapi.115.com`，二维码状态轮询走 `qrcodeapi.115.com`，文件/取链/搜索走 `proapi.115.com/open/*`（`Authorization: Bearer <access_token>`）；响应头回显 `X-User-Id` / `X-App-Id` 便于诊断。官方文档为语雀 `115yun/open`：设备码 `shtpzfhewv5nag11`、刷新 `opnx8yezo4at2be6`、列举 `kz9ft9a7s57ep868`、取链 `um8whr91bxb5997o`、搜索 `ft2yelxzopusus38`、错误码 `rnq0cbz8tt7cu43i`。
- **OAuth 2.0 + PKCE 设备扫码（三步流程，实测）**：
  1. `POST /open/authDeviceCode`（form：`client_id`、`code_challenge` = urlsafe base64(sha256(code_verifier)) 无填充、`code_challenge_method=sha256`；`code_verifier` 43–128 位）→ `data.{uid, time, qrcode, sign}`，其中 **`qrcode` 是二维码内容字符串，须由 Vane 自行渲染**（不是图片地址）；
  2. `GET qrcodeapi.115.com/get/status/?uid&time&sign` 为**长轮询**（无状态变化时挂起直至超时）：`state == 0` 二维码无效、`data.status == 1` 已扫码待确认、`== 2` 已确认、`== -1` 二维码已过期；
  3. `POST /open/deviceCodeToToken`（form：`uid`、`code_verifier`）→ `data.{access_token, refresh_token, expires_in = 7200}`；`refresh_token` 自首次授权起**固定 1 年**有效，刷新**不延长**。
- **列举与搜索接口事实**：`GET /open/ufile/files?cid&limit&offset` 响应 `data[]` 为缩写字段（`fid`/`pc`/`pid`/`fn`/`fc`/`fs`/`sha1`/`upt`/`ico`/`isv`/`aid`/`fta`，另有大量文档外字段），`limit`/`offset`/`fc`/`aid`/`fta` 等均为**字符串**——同步只采纳 `fc == "1" && aid == "1" && fta == "1"` 的条目（目录为 `fc == "0"`；其他未知 `fc` 值一律丢弃，不猜为文件）；分页必须显式固定 `o` + `asc` + `custom_order`（否则按"记忆排序"，offset 翻页会漏/重）；默认 `limit = 32`。`GET /open/ufile/search?search_value=&cid=&fc=2` 响应为全名字段（`file_id`/`pick_code`/`parent_id`/`sha1`…），`search_value` 支持文件名或 **sha1**，索引在移动/改名后约 1 秒内更新（偶发 `200` 空响应体，驱动层**自动重试一次**；连续两次空体按 `Protocol` 错误处理，**绝不**视为"无结果"——删除复核必须 fail-closed），`offset + limit <= 10000`。
- **SHA1 搜索完整性**：`StorageDriver::search_by_sha1` 返回 `SearchResult { entries, complete }`。当前 Open115 只请求 offset=0 的有界单页（limit 1–1000），仅当原始页短于实际请求 limit 且没有转换丢行时标记 complete；忽略不可靠的 count。响应缺少 data 数组按 Protocol 错误处理。匹配目标 file_id 可证明存在，未命中且 incomplete 必须中止删除复核并保留 PENDING，不以过滤后条数或单页未命中证明不存在；此版本不自动翻页。
- **驱动层落地约定（T1.3）**：`vane-drivers` 根层定义 `StorageDriver`/`DriverCapabilities`/`DriverError`/`DriverRegistry`，驱动无状态、每次调用接收 `&Credentials`、不持久化任何东西；`Open115Driver::new()`/`with_bases()` 返回 `Result`（HTTP 客户端构建失败直接报错，**不回退**到会跟随 302 的默认客户端），`Pkce.verifier` 以 `SecretString` 保存。`Open115Driver::list_dir` 默认页大小 1000、固定 `custom_order=2&o=user_utime&asc=0&fc_mix=0`，并**只返回** `aid == "1"` 且（文件）`fta == "1"` 的行，`next_offset` 以原始页长度判定、不信任 `count`；`download_url` 原样透传 UA 并经 `url` 解析取 URL 的 `t` 查询参数为 `expires_at`；`refresh` 为无状态 `/open/refreshToken`。**P2-1.3 新增两个能力**（`DriverCapabilities.flat_recent_listing` / `ancestor_chain`，`StorageDriver` 默认实现返回 `Protocol`）：`list_flat_recent(cid, offset, limit)` 按上节实测参数请求平铺倒序列表并把 `limit` 钳制到 `FLAT_LIST_MAX_LIMIT = 1150`；`dir_ancestors(cid)` 以 `limit=1` 请求同一接口并解析 `ListResponse.path[]`（`cid` 宽松为字符串、`name`），**无 `path[]` 即 `Protocol` 错误**（绝不当成"在任务根之外"的空链）。两者均复用 `/open/ufile/files` 的错误码状态机。错误体按 `errno ?? code` 归类到 `ErrorKind`（AuthExpired / ReauthRequired / RefreshThrottled / RefreshFailed / AppMisconfigured / RateLimited / Retryable / Permanent）：**仅当 `state` 为真且无非零码时才算成功**（`{"state": false, "code": 0}` 是失败），HTTP 429 → `RateLimited`；非 JSON 5xx → `Retryable`；5xx 响应体若回显的不是已知 115 业务码（如 `{"code": 503}`）同样 → `Retryable`，已知业务码则保持其分类。
- **取链接口事实**：`POST /open/ufile/downurl`（form：`pick_code`，支持逗号分隔批量）→ `data[<file_id>].url.url`；URL 形如 `https://cdnfhnfile.115cdn.net/<编码文件名>?t=&u=&s=&d=&c=&f=&k=&us=&uc=&v=`，`t` 为过期 Unix 秒（取链时刻 + 7200s），`u` 为 `user_id`；**UA 严格绑定**（见 §4.2）。
- **`refresh_token` 并发原子轮换**（官方：同一应用 id 同时最多 3 个登入、新登入踢掉较早者——未实测；刷新即作废旧 `refresh_token`，但**旧 `access_token` 在刷新后仍有效直至自然过期**，播放通道不会因轮换瞬断）：
  - `CredentialStore` Trait 定义在 `vane-core`，由 `vane-db` 实现；`vane-drivers` 保持零 DB 耦合，仅提供无状态 `/open/refreshToken` 调用。端口签名：`load(account_id) -> StoredCredentials{credentials, token_version}` 与 `store_refreshed(account_id, expected_version, &credentials)`——后者为比较并交换（CAS），版本不匹配返回 `VersionConflict`，且绝不在事务内发起 HTTP。
  - 由 `vane-server` 编排以下流程（**严禁在打开的 PG 事务中发起外部 HTTP 请求**）：
    1. 获取进程内账号级 `tokio::sync::Mutex`（多进程互斥场景辅以 `PgAdvisoryLockGuard` 会话级锁，详见 [database.md](database-baseline.md) §5）；
    2. 经 `CredentialStore` 读取最新 `token_version` 执行双检防止重复刷新；
    3. 事务外调用 `POST passportapi.115.com/open/refreshToken`（form：`refresh_token`）获取新双 Token（`expires_in = 7200`）；**仅由 `40140125`/`40140126` 被动触发，同一 `token_version` 绝不二次刷新**——刷新接口自身有频控，官方注明"请勿频繁刷新"；
    4. 收到新对后立即登记 pending，并在下次 await 前将加密恢复记录 fsync 到 `data_dir/token-recovery`，再以短事务乐观更新 `WHERE id = $1 AND token_version = $2` 加密落库并递增 `token_version`；DB 瞬断有界退避，记录保留至确认持久化或采用赢家。
- **编排落地约定（T3.1，`vane_server::token::TokenOrchestrator`，供 `DirectLinkResolver` 与 `vane-sync` 共用）**：
  - 读写账号经 `AccountDirectory` 端口（生产为 `PgAccountDirectory`），凭据经 `CredentialStore`（`PgCredentialStore`）；实现 `vane_sync::CredentialSource`（`load` / `refresh_rejected` / `mark_reauth_required`），`vane-sync` 直接以引擎实例为凭据源。
  - `load`：access token 未过期直接返回；过期则 `refresh_locked(expected_version)`。**调用方始终拿到凭据对应的 `token_version`**（`load_stored`），状态机据此判断"版本是否推进"。
  - `refresh_locked`：账号级 `tokio::sync::Mutex` → 跨进程 `PgAdvisoryLockGuard(AccountTokenRefresh)`（无池时仅进程内）→ 重放内存中待持久化的新凭据 → **双检 `token_version`**：版本已推进即直接改用赢家的凭据、不调 115（注意：**不能**以"access token 看起来未过期"作为跳过条件——被新登入踢掉的 token 仍可能未到期却被拒）→ 刷新通道冷却中则直接返回 `InCooldown` → 事务外调 `StorageDriver::refresh` → 以旧 `refresh_token_expires_at` 组装新凭据 → CAS 落库 → **显式 `unlock()`** 归还 Advisory Lock 会话（database.md §5.2 #3，绝不靠 `Drop` 分离连接）。
  - `refresh_rejected` 在账号互斥及刷新会话锁内先处理 pending，再判断被拒凭据与当前版本；pending 仍未持久化且自身被拒时返回类型化 `PersistencePending`，保留缓冲、不返回数据库旧对、不再次轮换旧版本。持久化成功后才允许刷新该新版本；CAS 失败须读到更高版本赢家才能采用，读取失败不丢记录。普通 load 的 pending 读取/重试/移除也由同一账号互斥串行化。
  - 轮换由 TokenOrchestrator 自有注册表持有，独立于播放、同步、审批调用方。调用方取消仅结束等待；停机先关闭刷新准入，在关闭锁池/查询池前按统一截止时间排空并 join。收到凭据后的登记、加密与同步 fsync 没有异步取消点，首次 CAS 或退避被强制中止仍可从记录恢复。同步 fsync 受磁盘速度影响，不承诺硬实时停机。
  - CAS 落库：`VersionConflict` 不覆盖，改用成功读到的更高版本赢家对及其版本；账号已删除则丢弃对应恢复记录，绝不重建账号。`Backend` 错误有界退避重试（默认 5 次），耗尽保留内存及加密恢复记录，下次 `load` 优先重试并供给缓冲凭据（绑定其产出版本）。若恢复记录写入失败，仍优先尝试数据库保存；二者均失败则返回固定脱敏错误并保留内存，不能宣称已可靠保存。
  - **持久恢复边界**：启动在开放服务前读取 `data_dir/token-recovery` 并只重放 CAS，不调用上游刷新。目录 0700、文件 0600，以现有主密钥和独立 `TokenRecovery(account_id)` AAD 加密；明文版本与凭据均在 AEAD 内。临时文件独占创建，写入/fsync 后不覆盖重命名，再 fsync 目录；完整临时记录也可恢复。损坏、密钥不符、不同内容冲突、symlink 或数据库版本回退均拒绝自动恢复并保留证据。同一数据目录只允许一个持有文件锁的 core。恢复日志的最后一个所有者释放时先显式解锁，再关闭目录描述符；其他线程启动子进程时短暂保留的描述符副本不得延长旧所有权，新的日志所有者仍须独占取锁。升级/重启必须保留数据目录与密钥；回退旧版本前须先恢复数据库、确认恢复目录为空。进程被杀发生在收到响应与完成 fsync 之间、存储故障、上游已轮换但响应未收到仍是不可跨系统原子化的窗口，必要时重新授权；不能靠删除恢复记录或还原旧 Token 消除风险。
  - `call(account, op)` 状态机：`AuthExpired` → `refresh_locked` + **仅重放 1 次**（同一 `token_version` 绝不二次刷新；该刷新额度与 `Retryable` 的有界重试计数**相互独立**，前置网络抖动不会吞掉刷新机会）；`RefreshThrottled` → 重读 `token_version`：已推进 → 直接用赢家凭据重放且不冷却，未推进 → `set_refresh_cooldown` 10 分钟并返回 `InCooldown`；`ReauthRequired` → `set_status(REAUTH_REQUIRED)` + 高优告警，后续调用直接拒绝；`AppMisconfigured` → 仅高优告警（提示检查全局 115 App ID 及其过审/有效期），账号状态不变；`RateLimited`/`Permanent` 原样上抛；`RefreshFailed`/`Retryable`/`Protocol`/`Transport` → 有界退避重试（默认 3 次）后上抛。`refresh` 调用自身返回 `RefreshThrottled` 时同样先重读版本。

### 5.2 确定性错误码状态机（Phase 1 即完整实现）

> 实现 `open115/error.rs` 时，须以 115 官方开放平台最新错误码文档及实测返回为最终核对准绳。

- **错误体形态（实测）**：认证接口返回 `{"state": 0|1, "errno": <code>, "error": "<msg>"}`（`state` 为数字），文件接口返回 `{"state": false, "code": <code>, "message"|"error": ...}`（`state` 为布尔）——解析时读 `errno ?? code`，`state` 容忍数字与布尔两种类型。
- `40140125`（access_token 无效：已过期、已解除授权或授权缓存不存在）：持锁刷新并重放原请求 1 次；`40140126`（access_token 与当前授权记录不匹配，典型为被新登入踢出）同处理。
- `40140116` / `40140119` / `40140120` / `40140137`：refresh_token 失效 / 过期 / 防篡改失败 / 终态失效——立即标记账号 `REAUTH_REQUIRED`，停止自动重试并告警（`accounts.refresh_token_expires_at` 到期由调度器同样置 `REAUTH_REQUIRED`，到期前 30 天预先告警）；`40140122`（超出授权应用个数上限）同归类并附带专门提示。
- `40140117`（access_token 刷新太频繁）：**不能直接等同于频控**——实测对已作废旧 `refresh_token` 的重放与数秒内的再次刷新均返回该码。处置规则：先重读 DB 中最新 `token_version`，若已被其他进程推进则直接改用新凭据重放、不冷却；版本未变才视为真实频控，写入 `account_quota_states.refresh_cooldown_until` 冷却 10 分钟。`40140121`（刷新失败）/ `40110000`（请求异常需要重试）：有界退避重试。
- **应用级错误（非账号问题，禁止置账号 `REAUTH_REQUIRED`）**：`40140106`–`40140110`（App ID 无效 / 应用不存在 / 未过审 / 已停用 / 已过期——`40140110` 在第一步即可判定）与 `40140118`（开发者证件已过期——**扫码确认后第三步才暴露**）均归为 `APP_MISCONFIGURED`，高优先级告警提示检查 Vane 自身的 115 应用配置与续期。
- HTTP `429` 或频控提示：
  - **Phase 1**：立即暂停当前同步任务、持久化 BFS 断点并将本次 `sync_runs` 置为 `PAUSED_COOLDOWN`，写入账号级 `sync_cooldown_until`（默认 30 分钟）；播放通道返回 `503` 且联动写入 `sync_cooldown_until` 暂停同账号后台同步；
  - **Phase 2（已落地，§5.3）**：独立 `SyncBreaker`（`sync_cooldown_secs`，默认 30 分钟）与 `PlaybackBreaker`（`playback_cooldown_secs`，默认 60 s）双域熔断，播放触发 429 联动触发 `SyncBreaker` 并写两列冷却；熔断打开期间快返 `503`/暂停，Half-Open 探测 + AIMD 恢复。半开探测只有通过全部 QPS、配额和优先级门控后才占用唯一探测名额。
- **硬性中止规则**：任何鉴权或频控异常均立即中止/暂停同步，**严禁进入删除阶段**。

### 5.3 限流与熔断演进（Phase 1 最小实现 vs Phase 2 增强实现）

应用层 `UpstreamCalls` 统一目录浏览、账号资料、云下载配额、事件授权的 OpenAPI 探测和播放取链：安装账号策略与持久化冷却，每次原请求、鉴权重放及瞬态重试都重新申请配额；本地准入拒绝直接返回，不计为上游 429、不触发重试或写入冷却。HTTP 超时只包住单次驱动操作，Token 轮换与保存沿用独立后台收尾。真实 429 的冷却从 governor 剩余时间换算落库；刷新频控暂停同步时使用账号 `sync_cooldown_secs`，不增加 429 计数、不降低 AIMD 因子，也不打开播放熔断。Cookie 事件采集的 429 复用同一冷却落库服务。

- **Phase 1（最小实现）**：每账号配置**两个独立 `governor` GCRA QPS 限流桶**——`list_qps`（初始保守默认 `1.0`，扫库列举）与 `downurl_qps`（初始保守默认 `2.0`，播放/探测取链；官方文档未给出任何数值限流，Wave 0 为避免触发频控**未做**阈值探测，数值列为长期运行观测项，支持在 `accounts.quota_config` 覆盖），防止扫库饿死播放或 `ffprobe` 突发打爆配额；配合 §5.2 错误码状态机与 `sync_cooldown_until` 冷却窗口。实现为 `vane_sync::RateLimiters`（`Channel::List` / `Channel::Downurl`，按 `(account, channel)` 建桶，QPS 变更时重建），`vane-server` 与 `vane-sync` 共用同一实例与时钟。
- **Phase 2 三通道配额与双域 AIMD 熔断（P2-1.2 落地，`vane_sync::QuotaGovernor`）**：由 `vane-server` 装配一个 governor 实例同时注入 `SyncEngine` 与 `DirectLinkResolver`；一切时间经可注入 `Clock`（生产 `SystemClock`，测试 `ManualClock`），全部行为有合成时钟确定性单测。
  - **三通道配额（每账号独立 QPS GCRA + QPM/QPH 环形窗，`quota_config` 的 8 个键即其策略）**：
    - `P0 播放通道`（`:8097` Direct Play 一律 P0；`:19798` 上活跃窗口内的 key 亦为 P0）：独占 `downurl_qps`/`list_qps` GCRA 桶与 **QPM/QPH 全窗**，排队最长 `p0_queue_timeout`（3 s）后快返 `RateLimited`（代理映射 `503`）；若下一槽位晚于截止时间则**不空等、立即快返**；P0 一旦放行，`p0_active_window`（5 s）内 P2 一律让步。
    - `P1 增量与元数据`（增量运行 `INCREMENTAL`/`PATH_TRIGGER`/`EVENT` 的列举、事件采集与元数据取链）：仅用非预留池——上限为 `effective − ⌈effective × p0_reserve_ratio⌉`，触及水位线即等待让步，无排队上限（后台任务，`SyncBreaker` 打开时快返；事件采集单次配额等待最多 30 秒，到期留待下轮）。
    - `P2 全量扫描与后台探测`（`FULL` 运行的列举、审批远端复核、`:19798` 非活跃 key 的探测）：同受非预留池约束，且仅在总小时利用率 `< p2_max_hour_utilization`（按 AIMD 后的有效预算计）且 P0 空闲时放行；受阻即原地等待（断点已按页提交，无进度损失），`SyncBreaker` 打开时运行以 `PAUSED_COOLDOWN` 挂起。FULL 冷却后仍须手动指定原目录续扫。
    - `:19798` Lavf 提权：`vane-proxy` 内 `ActivePlaybackWindow`（TTL `active_playback_ttl`，10 分钟）——`:8097` 上命中托管 item 的 Direct Play 302、`PlaybackInfo` 列出的 `/p/` 源、HLS 清单/分片、渐进转码（映射缓存已知时）均记录其 `play_key`；`/p/` 请求据窗口决定 `ResolveRequest.class`（活跃 → `P0`，否则 → `P2`），`:19798` 自身从不记录，后台探测无法把自己抬成活跃。`vane-proxy` 只透传提示，不依赖 `vane-sync`/`vane-db`。
  - **双域熔断隔离与 AIMD**：`SyncBreaker` 与 `PlaybackBreaker` 按账号物理隔离——扫库 429 只开 `Sync`，播放照常；播放 429 开 `Playback` **并联动开 `Sync`**（§5.2），冷却分别取 `sync_cooldown_secs` / `playback_cooldown_secs`。熔断打开期间任何类别请求都**快返**（P0 → 503，P1/P2 → 暂停/中止本轮复核），**不排队、不动时钟**；到期后放行**恰好一次** Half-Open 探测，真实成功响应即关闭并保持减半后的速率开始 AIMD 恢复，真实 429 立即重开并再减半（下限 `0.125`）。审批的配额准入不视作成功；非 429 失败或取消释放探测占用，保留半开状态与速率。AIMD：打开时当前有效速率 ÷2，关闭后连续 `RECOVERY_QUIET`（10 分钟）零 429 后在 `RECOVERY_RAMP`（10 分钟）内线性回升至 1.0。
  - **持久化对齐**：触发熔断的一方按 governor 算出的同一截止时间写 `sync_cooldown_until` / `playback_cooldown_until`（引擎及删除审批复核 429 → 仅 sync 列；播放 429 → 两列），因此调度器（读 DB）与内存熔断始终一致；同步运行启动时（持任务锁）`align_cooldowns` 以**持久化列为权威**——内存熔断可以快返与调速，但绝不比库里写的冷却更久（管理员清掉冷却后，下一次列举即为 Half-Open 探测）；`:19798` 热路径只做 `seed_cooldowns`（仅关闭态会被 DB 打开，避免并发触发被陈旧读取撤销）。`window_snapshot` 由 `vane-server` 每 2 s（以及状态跳变后的下一 tick）经 `SnapshotSink` 异步落库——锁外、独立语句，绝不在开放事务内做网络请求；重启后 `restore` 只取回 AIMD 因子，开/闭状态一律以冷却列为准。Admin API 改 `quota_config` 后立即 `governor.configure`，对下一次放行生效（含进行中的运行；QPS 变更重建桶，窗口与熔断保留）。

---

## 6. 同步引擎、四重删除门控与文件安全落盘

### 6.1 并发防重入、手动目录扫描与事件增量

**2026-12-03 封板后策略更新**：完整扫描仅由管理员手动指定目录执行。取消全量 Cron、无水印转全量和错误后自动全量兜底。旧 `cron_expr` 留作兼容读取，调度器不执行它。协议实测见 [115 操作事件](../open115-events.md)。

所有运行与文件修复、删除审批共用任务级 `PgAdvisoryLockGuard`，网络请求不在数据库事务内执行。任务创建及归属根变更另持全局 `SyncRoots` 事务级 advisory lock，在一个短事务内读取全部根目录、检查本地根全局互斥与同账号远端根互斥，再写入任务；任务级锁保护单任务操作，共同根目录锁保护跨任务约束。列表页面与持久化暂存、断点在短事务中提交；目录快照另行幂等回填。运行分为：

- **`FULL`：手动目录核对**。`POST /api/v1/sync-tasks/{id}/run` 必须提交 `{"mode":"FULL","directory":"Movies/2026"}`；目录相对任务根，`"/"` 是明确选择整个任务根。省略、空字符串、绝对非根路径、`..` 均拒绝。引擎专用入口 `run_scoped_full` 的空字符串表示显式选择任务根，普通 `run_task` 不接受无目标的 FULL。先定位并验证当前目录，再以它为种子 BFS；目录并发默认 1、最大 2，深度上限 64。`scope_path` 永久保留审计范围，断点保存 `target` 与目标 ID。仅所选子树参与快照淘汰、孤儿意向收敛、缺失计数和删除候选；路径按字面分隔符匹配，`A` 不包含 `AB`，`%` 和 `_` 不是通配符，删除预算基数也只计算该范围。匹配到相同 file_id 的迁移仍按真实位置收敛。若目录整体已消失，选择仍存在的父目录核对。
- **FULL 的恢复**：429 或进程重启后停在 `PAUSED_COOLDOWN`，只有手动再次指定**同一目录**才可继续；调度器、Webhook、增量和事件入口均不续跑 FULL。旧版无明确目标的 FULL 断点需要先停止，再手动选择目录新开运行。无效断点中止，绝不重新从任务根全扫。所有失败页均阻断缺失与删除阶段。
- **`INCREMENTAL`：时间增量补充新增**。使用实测的 `GET /open/ufile/files`，固定 `show_dir=0&cur=0&custom_order=2&o=user_utime&asc=0&fc_mix=0&record_open_time=0`，按上传/复制时间倒序。已有水印以水印减默认 10 分钟早停；无水印只从本轮开始时间减安全窗口处理近期文件，**不转全量**。每轮最多 20 个平铺页，祖先链缺目录自身时的父目录查找也限 20 页；达到上限中止并保留水印，提示手动核对所需目录。每个父目录在本轮首次使用时查询实时祖先链，确认包含任务根后回填快照并缓存本轮结果，避免旧目录名称被长期复用。成功且无下载/文件系统错误时单调推进到本轮开始时刻与暂存最大 mtime 的较大者；暂停/失败不推进。FULL 与其他模式均不推进任务全局增量水印。增量只补新增，时间字段不保证反映改名、移动或恢复。
- **`EVENT`：事件驱动的当前目录核对**。Cookie 独立加密保存，账号身份必须匹配已有 OpenAPI 授权。每账号默认每 60 秒采集一次，每轮从 offset 0 开始读取最近 24 小时，最多 10 页、每页 100 条，连续页至少间隔 5.1 秒并共享账号配额；对事件 ID 及字段快照比较，重复不派发，字段变化或历史记录消失仅产生复核线索。完整快照与任务队列在同一事务保存；失败、重复分页和截断不更新完整成功标记。截断时独立保存前缀快照用于去重，仍派发已看到的新变化；不把前缀中未见的旧记录当成消失。相同任务/file_id 合并且用 generation 防止旧结果覆盖新线索。同一提示目录采用 15 秒安静窗口，最早待处理项累计 120 秒后不再因新提示延后；这只是聚合等待上限，实际执行仍受调度、积压与配额影响。每账号每轮最多取 2 个任务、共 64 条到期提示，每任务形成一个持久化批次，忙碌或暂停的任务不重复查询位置。逐对象查询当前位置，同账号本轮内复用相同 file_id 的查询结果，再用 OpenAPI 实时祖先链核验任务根。相同目录只核对一次；递归祖先覆盖后代须由实时祖先 ID 关系确认，不使用历史路径或名称前缀推断。文件事件只列当前父目录一层，目录事件可核对其子树，整个批次共用至多 20 页、最多 256 目录的上限（同时受任务处理策略限制）。**任务根事件始终只列根层，不展开整棵树**。越界、位置未知、处理失败或超过上限显示待核对；历史覆盖不足和 Cookie 失效显示账号状态，不启动全量。EVENT 暂停后沿用原运行 ID，从头重新核验批次目录的实时路径和覆盖关系，不把 offset 当不可变游标。队列保存受理时的 generation 和运行关联；调度器恢复完成后，事件工作器按持久化结果收尾，旧批次不得确认新到达的提示。任何目标超限时整批保守标记待核对。

  事件采集每轮最多并行处理 2 个账号，为后台锁池中的任务锁保留容量；单账号采集与队列关联仍受 AccountEvents 会话锁保护。关联持久化后，同步运行交给 RunRegistry 后台执行，不等待目录核对结束才处理其他账号；账号锁在派发完成后释放，任务锁贯穿核对。全局最多 4 个事件同步批次在途，容量满时提示继续待处理，不提前确认或清除；终态按持久化 generation 收尾，停机统一排空。验证见 [同步安全与后台隔离记录](../history/validation/testing-sync-safety-2026-12-04.md)。

- **`PATH_TRIGGER`：Webhook 定点入库**。必须指向任务内的非根目录，经过实时祖先链和路径定位后执行有界 BFS（默认最多 256 目录）；不推进水印。没有目录快照时沿路径逐层定位，恢复时再次核对目标 ID/路径。旧目标已移动则丢弃旧暂存并重新定位，找不到目标则中止。
- **`FILE_REPAIR`：显式文件选择修复**，见 §7.8。

**删除边界**：仅成功完整列举所选目录的 FULL 可执行缺失计数与删除四重门控。EVENT、INCREMENTAL、PATH_TRIGGER 和 FILE_REPAIR 都不删除、不因未见文件推进缺失计数、不清理范围外快照、不采纳未列出对象的身份。事件删除、移出范围或无法确认当前位置的线索保留为待核对，由管理员选择相关目录扫描，达到宽限与预算条件后才删除托管文件。事件历史不是可靠变更日志，“队列空”也不代表完整对账。

### 6.2 同步流水线执行顺序

单次手动目录核对按以下 8 步执行。部分模式复用安全落盘；缺失与删除仅 FULL 在显式范围内执行，只有 INCREMENTAL 推进全局时间水印（见 §6.1）：

1. 获取 `PgAdvisoryLockGuard`，创建新 `sync_runs`（原子递增 `sync_tasks.last_run_seq` 分配单调 `run_seq`，记录活跃基数 `N_video`/`N_meta`）或恢复未完成的 `PAUSED_COOLDOWN` 运行；
2. 遵循 `list_qps` 执行有界 BFS 列举，每页拉取结果在事务外完成 HTTP 后，**与 `bfs_checkpoint` 在同一短事务原子写入 `sync_run_items`**，并顺带清理已遍历本地目录的残留 `.vane.tmp.*`；
3. 整轮 BFS 耗尽且 `failed_dirs == 0` 后，基于持久化 `sync_run_items` 与 `media_files` 计算全量差分（先收口异常残留的 `WRITING`/`MOVING` 意向状态；远端命中文件刷新 `last_seen_run_seq = current_run_seq`、`missing_scans = 0`、`delete_protected = FALSE`，若存在 `PENDING` 待删则自动撤销）；
4. 执行非覆盖移动/重命名匹配（`file_id` → `play_key` → 唯一 `(sha1, size)`），走 DB `MOVING` 意向 + 原子非覆盖移动；
5. 执行新建（走 DB `WRITING` 意向 + `persist_noclobber`）与内容变更文件的原子落盘及 DB 幂等入库；
6. **仅当整轮 BFS 彻底完成且 `failed_dirs == 0`、无鉴权/频控中断时**，推进未见文件的缺失计数（以 `last_missing_run_seq < current_run_seq` 保证同一 `run_seq` 重试绝不重复累加 `missing_scans`），并将远端消失的 `CONFLICT_CREATE`（本地从未落盘）直接标 `DELETED`、达到 `soft_delete_scans` 的持盘记录纳入候选待删集；
7. 按视频与元数据双维删除预算评估：未触发冻结则仅 `unlink` `media_files` 已登记文件并清理空目录；触发冻结则全部写入 `pending_deletes` 并将对应行置为 `DELETE_FROZEN`；终态收尾清理本次 `sync_run_items` 暂存数据；
8. 显式释放 Advisory Lock，去抖 30–60 秒后仅通知 `task_media_servers` 关联媒体服务器刷库。

物化阶段返回显式的完成、暂停或中止结果。元数据取链遇到 429 时将运行置为 PAUSED_COOLDOWN，保留已完成的目录断点与暂存项，跳过 FULL 删除和增量水印；恢复时沿用同一运行重新物化。取链发现账号需重授权或刷新失败时中止运行，同样不进入删除阶段。普通单文件下载或文件系统失败保留在统计中；它们使本轮增量水印不具备推进资格，但不改变完整目录枚举对 FULL 缺失判断的依据。阶段结果负责恢复、删除和水印资格，统计仅用于观测。

### 6.3 分类落盘与 `.strm` 命名规则

按任务过滤与三类元数据下载开关的 API、默认值及既有文件保护契约见 [日常使用增强](../operations-p1.md#任务同步策略)。

**按任务同步策略**：任务 API 的 `sync_options` 完整替换 `exclude_dirs`、`exclude_files`、`min_video_bytes`、`download_nfo`、`download_subtitles`、`download_images`。省略整个对象保留现值；新建或对象缺字段时默认规则为空、10 MiB、三个下载开关均开启。每份规则最多 64 条，每条 1–128 字符，禁止路径分隔符与控制字符；忽略大小写，以完整名称匹配，仅支持 `*`（任意字符）及 `?`（单字符）。目录规则检查任意层级及定点目标祖先。阈值允许 0–1 TiB（0 保留短视频）；管理台以 MiB 输入，API 以字节保存。运行开始时固定策略，适用于 FULL、INCREMENTAL、PATH_TRIGGER、EVENT 与显式文件修复。已有排除项保留本地文件、管理记录、缺失计数及未完成写前意向，不作为远端消失或改 ID 的移动候选。重新纳入策略后恢复普通同步和自动删除判定；显式删除审批仍是管理员操作。

- **视频白名单**：写 `.strm`（按任务 `min_video_bytes` 过滤小视频，默认 < 10 MiB；字节完全一致跳过覆写以保护 `mtime`）。
  - **同名多版本 `.strm` 命名与粘性原则**：同目录下清洗后主文件名（stem）未被占用时，去源扩展名生成 `{stem}.strm`（兼容 Emby/JF 同名 `.nfo`/字幕配对）；**已落盘且处于 `ACTIVE` 的 `.strm` 路径具有粘性，绝不因同目录后续新增同名文件而改名**（防止 Emby 条目身份与观看进度丢失）；仅后续新到达的碰撞视频文件按确定性规则生成 `{stem} - {ext}.strm`（Wave 0 实测 Emby 4.9.5 对 `.strm` **永不**合并为多版本——连官方 `- 1080p`/`- 2160p` 命名亦各为独立条目、`PresentationUniqueKey` 互不相同；`{stem}.{ext}.strm` 会被解析成脏标题 "VaneSpike.mkv"，故改用 ` - {ext}` 形式让标题保持干净），若清洗/截断后仍碰撞，追加 `file_id` 6 位确定性 BLAKE3 哈希 `{stem} - {ext}.{hash6}.strm`。
- **元数据**：字幕/NFO（≤ 50 MB）与图片（≤ 30 MB）按 `(size, sha1, mtime)` 增量下载到本地同目录，并作为**独立记录**入库 `media_files`（按 `file_category` 区分）。变更判定在刷新远端事实**之前**进行：远端 `size`/`sha1`/`mtime` 任一变化或本地副本缺失（以 `dirfd` 实际探测为准，而非仅看 DB 字段）即重新下载；下载/落盘失败不提交 `update_remote_meta`，变更信号保留到下一轮重试。
- **其他**：杂项临时文件忽略。

### 6.4 四重删除安全门控与非覆盖移动

- **绝不删除未登记文件（最高安全底线）**：Vane 只操作在 `media_files` 表中明确登记的本地路径；同目录下由 Emby/Jellyfin 自行刮削生成的 NFO、海报、剧照等未登记文件，**严禁删除或覆盖**（清理空目录仅移除真正为空的目录）。
1. **扫描零报错断言**：整轮 BFS 队列耗尽、`failed_dirs == 0`、未触发频控/鉴权异常且根目录有效，否则无条件跳过删除阶段。
2. **非覆盖移动/重命名优先匹配**：
   - 所有受管文件（含视频与元数据各自独立记录）按 `file_id` → `play_key` → 唯一 `(sha1, size)` 匹配同任务文件。
   - **内核强制非覆盖，严禁退回覆盖式 `rename`**（POSIX 普通 `rename` 在目标已存在时会静默替换，“先检查不存在再普通 `rename`”存在 TOCTOU 竞态）：
     - Phase 1 以 **Linux（内核 ≥ 3.15）** 为运行基线，在 `unsafe_code = "forbid"` 下通过安全 API 执行**操作本身保证不覆盖**的原语：移动使用 `rustix::fs::renameat_with(src_dirfd, src, dst_dirfd, dst, RenameFlags::NOREPLACE)`（macOS 开发环境可用 `RenameFlags::EXCL` 或 POSIX `link` + `unlink`）；新建落盘使用 `tempfile::NamedTempFile::persist_noclobber`；
     - 若底层文件系统/平台不支持非覆盖原语（如返回 `ENOSYS`/`EOPNOTSUPP`/`EINVAL`），**严禁降级为覆盖式 `fs::rename`**，必须直接失败并记入冲突/告警，确保绝不误覆盖目标文件。
   - 若目标路径已被其他文件（受管或未受管）占用，**暂停该条移动、将记录置为 `CONFLICT_MOVE`（保留原 `local_rel_path` 归属并记录 `pending_target_path`）并告警，严禁覆盖目标且严禁删除源文件**；安全完成移动的条目不计入删除预算。
3. **双维删除预算冻结（视频与元数据分算）**：
   - 详见 [database.md](database-baseline.md) §4.2：视频主预算（默认 `D_video > 50` 或 `D_video > 5 && D_video / N_video > 1%`）与元数据独立预算（默认 `D_meta > 200` 或 `D_meta > 20 && D_meta / N_meta > 5%`）**任一触发**即冻结本次任务全部物理删除、写入 `pending_deletes` 并告警，待人工审批放行或丢弃。
4. **可选软删除宽限期**：支持 `soft_delete_scans = 2`，通过 `missing_scans` 计数追踪；首次缺失仅递增计数不计入删除预算 `D`，连续两次完整零报错扫描确认消失后才进入删除预算评估与后续清理。

登记路径仅保留 Vane 的路径预约与恢复线索，不能证明外部替换后的对象仍受管。更新、移动源、自动删除及审批删除统一按**操作前原记录**核验当前常规文件：`.strm` 为规范 URL（含配置别名），元数据为非空 SHA1＋大小。无法验证（含无 SHA1 元数据、符号链接、超大文件或外部改写）时不触碰当前对象；移动记 `CONFLICT_MOVE`，更新保留原内容事实并报错，删除不记 `DELETED`，审批保持 `PENDING` 并返回 409 `local_ownership_conflict`，即使跳过远端复核也不能绕过本地校验。缺失对象仍可非覆盖重建或幂等删除；外部工具恢复原内容或移走占位后可重试。相同规范内容允许重新确认归属，不以 inode 身份作为判据。

归属校验与文件系统调用不是跨进程原子操作：任务锁只串行化 Vane，dirfd/NOFOLLOW 保护目录解析，NOREPLACE 保护移动目标；不承诺消除外部写者在校验后、rename/unlink 前或读盘期间的竞争。共享目录的写入方须协同停写后执行更新/移动/删除；本修复保护在操作前已完成的替换，不宣称防御恶意并发写者。

### 6.5 POSIX 原子写盘与路径治理不变量

同步、意向恢复、删除及审批的根目录打开、读写、可选 fsync、移动和空目录清理均通过共享的受限 `BlockingFs` 在 Tokio blocking 线程执行，默认最多 4 个完整文件操作并行；目录打开到最终落位的操作在同一闭包内完成。准入许可由 blocking 闭包持有。异步运行取消后，已开始的磁盘操作继续完成，并保留同一任务的 Advisory Lock，完成后才销毁锁会话；新运行与管理修改不能提前进入。普通完成仍显式确认解锁。此隔离不代表已完成慢盘或播放延迟的负载验收。

- **任务本地根目录禁重叠**：创建或更新 `sync_tasks` 时，校验规范化后的 `local_root` 严禁与其他任何任务**相同或存在父子嵌套包含关系**。
- **符号链接与目录替换 TOCTOU 防护**：路径组件严禁包含 `.` / `..` / 绝对路径前缀；不仅做字符串路径 `strip_prefix` 校验，更须基于打开的 `local_root` 目录句柄（`dirfd`）逐级使用 `O_DIRECTORY | O_NOFOLLOW` 打开子目录（推荐 `rustix::fs::openat` 或 `cap-std` 安全封装），所有 `openat`/`renameat_with`/`unlinkat` 均相对已校验的父 `dirfd` 执行，从根源消除“检查符号链接后再按路径操作”的目录替换 TOCTOU 竞态。
- **清洗、截断与碰撞检测**：
  - 路径组件强制 Unicode NFC 规范化、SMB 非法字符清洗、**Windows/SMB 保留设备名**（`CON`、`PRN`、`AUX`、`NUL`、`COM1`–`COM9`、`LPT1`–`LPT9`，加安全后缀避让）及**尾部点号/空格**去除；
  - 按可配置 `max_component_bytes` 字节截断（取值 32..=255，默认 240B，群晖 eCryptfs 可设 130B；截断保留扩展名并附 6 位确定性 BLAKE3 哈希 `{stem}.{hash6}{ext}`，碰撞消歧为 `{stem} - {ext}.{hash6(file_id)}.strm`（哈希插在最后一个扩展名之前））；
  - 若清洗/截断后同目录内仍与另一受管文件或未受管本地文件碰撞，**禁止静默覆盖**：受管同目录碰撞按 `file_id` 确定性后缀消歧；未受管占用则按场景区分——新文件置 `CONFLICT_CREATE`（`local_rel_path = NULL`），已有文件移动置 `CONFLICT_MOVE`（保留旧 `local_rel_path`），均暂停落盘并告警。
- **写前意向、安全纳管与 `fsync`**：新建文件先在 DB 写入 `WRITING` 意向（携带目标 `local_rel_path`），再使用 `tempfile::Builder::new().prefix(".vane.tmp.").tempfile_in(parent_dir)` 写入并通过 `persist_noclobber` 非覆盖落位；若目标已存在（如清库重扫/删建任务），仅在满足强指纹条件（`.strm` 逐字节匹配 Vane 规范 URL，或元数据具备非空远端 `sha1` 且 `(size_bytes, sha1)` 一致）时安全纳管为 `ACTIVE` 且零覆写保 `mtime`，否则置 `CONFLICT_CREATE` 绝不覆盖（详见 [database.md](database-baseline.md) §4.5）；已登记文件的内容更新必须先按原记录的强指纹确认当前字节，才允许原子替换；原指纹不符或无法确认则保留文件和旧事实并报告 `local_ownership_conflict`；残留 `.vane.tmp.*` 在同步遍历对应目录时顺带清理。逐文件 `sync_all()` 为可配置项（默认关闭，避免初次同步数万可重建 `.strm` 时在 NAS 机械盘产生严重写放大）。

### 6.6 刷库通知

每个任务独立合并刷新请求。默认静默 45 秒后派发，持续触发时以该任务首个待处理请求的 90 秒为到期上限。运行中收到同任务新请求会保留到下一轮。同一时刻最多执行 4 个任务的刷新，同一任务串行，全部执行槽被占用时按到期顺序等候。刷库仅使用 `media_servers` 管理员 API Key 通知 `task_media_servers` 关联的媒体服务器（Phase 1 支持 Emby 4.8.x / 4.9.x 按库刷新及 Jellyfin 10.9+/10.10+ 标准刷新；`[Phase 2]` 完善 Jellyfin 10.10+/后续新版细节适配）。

2026-12-02 核对本机 Jellyfin 10.10.7 运行实例的 OpenAPI。媒体库列表为 `GET /Library/MediaFolders`。按库刷新端点的查询参数为 `metadataRefreshMode`、`imageRefreshMode`（默认均为 `None`）以及三个默认关闭的替换/预览选项。关闭实时监控与定时全库扫描后，用二级子目录的新 `.strm` 与同名 `.nfo` 对照：`None` 发现路径但 135 秒后仍无 NFO 标题和剧情；`Default` 在 14.1 秒读出两者，扫描任务执行记录保持不变。Vane 因此显式发送两个 `Default` 和三个 `false`。Emby 延用已验收的按库递归刷新。管理员在 `GET /api/v1/media-servers/{id}/libraries` 查看字符串库 ID 和名称，`POST /api/v1/media-servers/{id}/test` 以同一只读请求验证当前保存的 API Key。

2026-12-02 同实例预热联动补验发现首批入库边界：新建空库初扫完成后，在库根加入 2 个 STRM 和 1 个 NFO，上述按库元数据刷新返回 204，但 60 秒后仍无视频；完整发现扫描后导入 2 条。因此 Jellyfin 的绑定库通知先用同一 API Key 查询 `GET /Items?ParentId=<library_id>&Recursive=true&MediaTypes=Video&Limit=1`；仅当有效响应明确为 `TotalRecordCount=0` 且 `Items=[]` 时改发 `POST /Library/Refresh` 发现首批文件。已有视频的库继续上述按库刷新；查询失败、无效或超过 2 MiB 时保留按库请求，不据未知结果扩大扫描范围。Emby 延用递归按库刷新。预热的 `ParentId` 绑定范围始终保留。协议对照与完整联动结果见 [MediaInfo 预热](../mediainfo-prewarm.md)。

### 6.7 同步层落地约定（T2.1，`vane-sync`）

- **启动对账**：`vane_sync::reconcile_startup` 在调度器启动前执行 `sync_runs::reconcile_stale_running`（仅对**任务锁空闲**的 `RUNNING` 行：逐任务 `pg_try_advisory_lock` 探测，锁忙即有活进程在跑该任务、原样跳过，拿到探测锁后在持锁期间归档并释放，绝不误杀活跃运行——多实例共用一库或并行测试各持一个 `App` 时亦成立），有 `bfs_checkpoint` → `PAUSED_COOLDOWN`，否则 → `ABORTED_ERROR` 并清暂存），再对每个任务执行 `supersede_extra_paused`（**同一任务至多一条可续扫运行**：较旧的 `PAUSED_COOLDOWN` 置 `ABORTED_ERROR` 并删其 `sync_run_items`，避免再次启动时暂存孤儿化），最后 `purge_orphan_staging` 清理终态运行残留的暂存行。任务运行前亦先 `supersede_extra_paused`，存在暂停运行时优先恢复原 `sync_run_id`/`run_seq`；FULL 仅接受手动指定原目录恢复，其他入口返回冲突或跳过。
- **配额与熔断接入（P2-1.2）**：运行启动时 `governor.configure(account, quota_config)` 并以 DB 冷却列 `align_cooldowns`、每进程每账号首次读取快照时用 `restore` 初始化 AIMD 因子，后续运行沿用内存中的恢复进度；`FULL` 运行的列举为 P2、`INCREMENTAL`/`PATH_TRIGGER` 为 P1、元数据取链为 P1、审批远端复核为 P2；governor 拒绝（`SyncBreaker` 打开）时列举页返回 `Paused`（运行以 `PAUSED_COOLDOWN` 挂起）、元数据下载推迟到下轮、复核轮中止；每页/每链成功上报 `on_success(Sync)` 以闭合 Half-Open 探测。`429` → `cool_down()` 先 `on_rate_limited(Sync)` 再按熔断同一截止写 `accounts::set_sync_cooldown`（`sync_cooldown_secs`，默认 30 分钟）；
- **凭据与错误码边界**：引擎经 `CredentialSource` 取凭据（刷新编排留在 `vane-server`），`AuthExpired` 时对该请求调用 `refresh_rejected(rejected)` 强制刷新被拒的那对凭据（编排层双检：若存储中已是更新的对则直接复用，同一 `token_version` 绝不二次刷新）并**仅重放 1 次**——按单次请求计、无整轮配额，扫满数小时的库可多次续期；刷新失败即中止；`ReauthRequired` → 经 `CredentialSource::mark_reauth_required` 置账号 `REAUTH_REQUIRED` 后 `ABORTED_ERROR`（驱动在列举/下载链接/审批复核中直接返回该码时同样置位）；`AppMisconfigured`/刷新类错误 → `ABORTED_ERROR`；`Retryable`/`Transport`/超时 → 有界重试（默认 3 次、退避翻倍）后计入 `failed_dirs`；`Permanent` 直接计 `failed_dirs`。**`failed_dirs > 0`（含超出 `max_depth` 被跳过的目录）的运行整体 `ABORTED_ERROR`，不做差分、不落盘、绝不进入删除阶段**。
- **BFS 与断点**：`list_qps` 经 governor GCRA 令牌桶限流；`max_concurrent_dir_fetches`（1..=2）个 worker 共享队列，断点为 `{ queue: [...], cursors: [ { dir_id, rel_path, depth, offset } | null, ... ] }`，与暂存页同事务提交。跨 worker 的游标推进、页事务及共享状态发布串行执行；候选状态只在提交成功后发布，其他 worker 不得持久化尚未落库页面的进度（过滤空页同样适用），远端 HTTP 仍在状态锁和事务之外；根目录在 BFS 开始时即写入 `cloud_dirs`（`remote_rel_path = ""`），供审批复核按父目录回退列举。
- **路径与落盘**：全部目录/文件操作经 `rustix` 以 `local_root` 句柄逐级 `openat(O_DIRECTORY | O_NOFOLLOW)` 相对执行（零 `unsafe`）；遇到符号链接目录即拒绝（Linux `ELOOP`/macOS `ENOTDIR`），计入 `fs_errors` 并保留 `WRITING` 意向待修复后重试。新建临时文件用 `openat(O_CREAT | O_EXCL)` 直接在被校验的 dirfd 下创建 `.vane.tmp.*`（`tempfile_in` 只接受路径、无法做到 dirfd 相对，故未采用），落位用 `renameat_with(RENAME_NOREPLACE)`（Linux `RENAME_NOREPLACE`，macOS `renamex_np(RENAME_EXCL)`）；内核/文件系统不支持时**绝不**退化为覆盖式 rename，转 `CONFLICT_CREATE`/`CONFLICT_MOVE` 并以 `unsupported_renames` 告警。已登记文件的内容更新先读盘比对：与目标字节相同则零写入；字节不同只有匹配原记录强指纹时才用替换式 rename 原子覆盖；不匹配则保留原对象、原内容事实并记 `fs_errors`。规划路径时排除该行自身当前路径，避免"自己与自己碰撞"。
- **差分与意图收敛**：先收敛远端已消失的 `WRITING`/`MOVING` 残留（`WRITING`：目标在盘且强指纹匹配 → `ACTIVE`，缺失（含父目录尚未创建）→ `DELETED`，异内容 → `CONFLICT_CREATE`；`MOVING`：旧路径在 → 回 `ACTIVE` 旧路径，旧路径不在且新路径**强指纹匹配** → `ACTIVE` 新路径，新路径为异内容文件 → `DELETED` 且不纳管、不触碰目标，均不在 → `DELETED`），再按 `remote_rel_path, file_id` 顺序逐条处理；`ACTIVE` 且远端路径未变的行路径粘性不变；移动被阻塞（`CONFLICT_MOVE`）的行保留旧路径且不再尝试在目标创建（旧路径已不在盘上时回退为新建流程），阻塞期间远端内容变化（含被采纳对象的新 pick code）先在持有路径就地刷新内容、落盘成功后才提交远端事实，下载延迟或失败则不提交以保留变更信号；移动失败后的"目标已有文件"同样只以强指纹判定移盘是否完成；远端 `size`/`sha1`/`mtime`/`pick_code` 变化经 `update_remote_meta` 刷新并递增 `row_version`（在本地内容对齐之后提交）；全部命中行批量 `touch_seen`——命中是远端事实，单文件本地 FS 报错（计入 `fs_errors`、运行继续）不影响其 `last_seen_run_seq` 刷新，因此绝不会推进缺失计数。`min_video_bytes` 视频样本在分类阶段即跳过（计入 `samples_skipped`）。
- **删除阶段**：远端消失的 `CONFLICT_CREATE` 直接标 `DELETED`（允许 `local_rel_path = NULL`，绝不触碰磁盘）；持盘且未见的行经 `advance_missing`（同 `run_seq` 幂等）推进，达到 `soft_delete_scans` 才成为候选；预算触发时在**同一事务**内逐行按版本守卫转 `DELETE_FROZEN` 并以冻结后的版本写 `pending_deletes.expected_row_version`（版本已变的候选跳过，绝不产生无审批条目的僵尸行）；文件重现则同一事务内 `AUTO_CANCELLED_REAPPEARED` + 回 `ACTIVE`。
- **审批执行器**（`approve_pending`/`reject_pending`，持任务锁）：DB 重校验失败 → `SKIPPED_STALE`；远端复核中 `search_by_sha1` 按 `file_id` 过滤，无 `sha1` 经 `cloud_dirs` 反查父目录后分页 `list_dir`（父目录未知 → 仅该条 `SKIPPED_STALE`，批继续）；驱动 `Protocol`（连续两次空体）/`429`/鉴权错误 → **中止本轮复核**，其余条目保持 `PENDING`；重现条目仅撤销自身（`AUTO_CANCELLED_REAPPEARED`，本地文件在盘则回 `ACTIVE`，否则 `DELETED` 待下轮重建）；复核后再次核对版本再 `unlink`（`ENOENT` 视为成功）并只清理真正为空的目录。`skip_remote_recheck = true` 跳过复核。驳回 → `ACTIVE` + `delete_protected = TRUE` + `missing_scans = 0`。
- **刷库通知实现**：`Debouncer`（按任务去抖与限时派发，见 §6.6）在后台任务中调用 `RefreshNotifier`；`HttpLibraryNotifier` 用 `media_servers.api_key_enc` 解密出的管理员 Key POST Emby `/emby/Library/Refresh` 或 `/emby/Items/{library_id}/Refresh?Recursive=true`，Jellyfin 为无 `/emby` 前缀的同形路径。
- **运行准入与恢复**：`RunOptions.mode` 决定新运行；FULL 必须通过显式目录入口，暂停 FULL 仅接受同目录手动请求。其他暂停模式可自动恢复。FULL/PATH_TRIGGER 的断点为带 target 的 BFS；INCREMENTAL 为页面偏移；EVENT 为 1–64 个目录 ID 和递归策略组成的批次，兼容旧单目录断点，并在恢复时重新查询当前状态。无法解码的断点中止而不扩大扫描范围。所有 OpenAPI 调用共用配额、超时、单次刷新重放与有界退避。

---

## 7. 安全、配置事实源与 Phase 1 引导管理面

### 7.1 配置三层事实源与加载约定（禁止文件与 DB 双源漂移）

115 App ID 仅使用全局设置，允许未配置启动，填写并保存后才能生成仅 OpenAPI / 一次扫码双凭据授权会话。数据库写入立即作用于新会话；启动配置不提供 App ID，清除设置停用新的授权会话。见 [115 全局设置与账号资料](../open115-account-settings.md)。

账号详情概览单独展示 115 云下载任务配额：`GET/POST /api/v1/accounts/{id}/offline-quota` 经 OpenAPI Bearer 读取 `/open/offline/get_quota_info`，不依赖事件 Cookie；计数、套餐和到期明细与容量、Vane 接口请求限额区分。使用独立有界内存缓存（成功 5 分钟、尝试间隔至少 60 秒、Token 版本隔离），沿用 Admin 鉴权、TokenOrchestrator 与共享 P1/List governor；普通列表轮询不查询上游。接口、异常与数据边界见 [云下载配额](../open115-account-settings.md#115-云下载配额)。

账号详情的「云下载」页支持批量链接添加、保存目录选择、分页状态/进度、删除记录及清理已完成/失败任务。独立 `/api/v1/accounts/{id}/offline-tasks` 接口使用 OpenAPI Bearer 与共享 P1/List governor，写入仅对确定的鉴权失败重放，不对结果不确定的网络/协议故障重发；删除与清理保留网盘源文件。无新增持久化表，下载完成仍由既有同步策略处理。详见[云下载任务](../open115-offline-tasks.md)。

| 配置层 | 载体 | 管辖内容 | 变更生效方式 |
| --- | --- | --- | --- |
| **启动引导与静态策略层** | TOML 配置文件 + `VANE_*` 环境变量 + CLI 参数 | 监听地址/端口、DB 连接串、`VANE_MASTER_KEY`、数据目录、`trusted_proxy_hops`、日志级别、扩展名白名单、UA 规则、`internal_base` 别名、`[Phase 2]` `webhook_secret`（路径触发 Webhook 鉴权）与 `metrics_unauthenticated`（`/metrics` 免鉴权开关） | 引导项重启生效；静态策略项支持 `SIGHUP` 热重载至 `ArcSwap` |
| **业务实体层（唯一事实源）** | PostgreSQL 18 | `application_settings`（全局 115 App ID 与四组日常策略覆盖）、`accounts`（含 `quota_config`）、`media_servers`（路由/上游/路径映射）、`sync_tasks`（删除预算、宽限扫描、字节截断、`fsync_files`、Cron）、`task_media_servers` | 仅经 Admin API / DB 修改，**绝不写回本地配置文件** |
| **运行时只读快照** | 进程内 `ArcSwap` | `media_servers` Host/Port 路由表、`media_server_id -> HashSet<task_id>` 作用域集合、静态策略快照 | Admin API 写库提交后或 `SIGHUP` 后立即无锁切换 |

通知、播放规则、直链改写与同步历史保留可从 Web 独立保存到数据库，覆盖当前启动值；删除该组覆盖恢复当前已加载的启动配置，SIGHUP 保留数据库覆盖。版本冲突、密文、核心/代理生效状态与通知测试契约见 [日常策略设置](../admin-policies.md)。

115 App ID 仅从 Web 全局设置保存到 `application_settings`，不读取 CLI、环境变量或 TOML。未填写或清除后拒绝创建新的 OpenAPI / 一次扫码双凭据授权会话，已开始会话捕获的应用及现有账号 Token 沿用自身有效性。

- **配置文件格式与加载优先级**：采用 **TOML**（默认路径按 `--config <path>` → `VANE_CONFIG` → `./config.toml` → `/etc/vane/config.toml` 顺序探测；所有必填引导项均由环境变量提供时允许无文件启动）。覆盖优先级为：**CLI 参数 > `VANE_*` 环境变量 > TOML 配置文件 > 内置默认值**（核心环境变量包括 `VANE_DATABASE_URL`、`VANE_MASTER_KEY`、`VANE_ADMIN_TOKEN`、`VANE_DATA_DIR`、`VANE_LOG_LEVEL`）。
- **数据库身份与密码传递**：Compose 先用原初始化身份和 `VANE_PG_PASSWORD` 执行一次性 `vane migrate`，成功退出后启动使用 `vane_runtime`/独立 `VANE_PG_RUNTIME_PASSWORD` 的常驻进程；运行容器不接收维护密码。两者分别经标准 `PGPASSWORD` 传原值，URL 不含密码；URI 中的显式密码仍优先。这些维护字段不属于 TOML 静态键。旧卷保留原密码、数据与密钥，仅新增运行密码并执行迁移；权限、升级和恢复契约见 [数据库 §6](database-baseline.md#6-部署与备份恢复运维基线)。
- **T1.1 固定的静态层键名与默认值**：TOML 键与环境变量一一对应（`database_url`/`VANE_DATABASE_URL`、`data_dir`/`VANE_DATA_DIR`、`admin_token`/`VANE_ADMIN_TOKEN`、`master_key`/`VANE_MASTER_KEY`、`log_level`/`VANE_LOG_LEVEL`、`proxy_listen`/`VANE_PROXY_LISTEN`、`resolver_listen`/`VANE_RESOLVER_LISTEN`、`admin_listen`/`VANE_ADMIN_LISTEN`、`trusted_proxy_hops`/`VANE_TRUSTED_PROXY_HOPS`、`internal_base`/`VANE_INTERNAL_BASE`、`internal_base_aliases`/`VANE_INTERNAL_BASE_ALIASES`（逗号分隔）、`video_extensions`/`subtitle_extensions`/`image_extensions`/`nfo_extension` 及对应 `VANE_*_EXTENSIONS`）。默认监听 `0.0.0.0:8097`、`127.0.0.1:19798`、`127.0.0.1:19799`；容器内必须用 `VANE_RESOLVER_LISTEN`/`VANE_ADMIN_LISTEN` 改绑 `0.0.0.0`，暴露面改由 compose 的宿主机端口映射控制（`19799` 仅映射到宿主机回环）；必填引导项为 `database_url`、`data_dir`（绝对路径）、`admin_token`、`internal_base`；TOML 使用 `deny_unknown_fields`，拼错的键直接报错。
- **`[Phase 2]` P2-1.1 新增静态键**：`webhook_secret`/`VANE_WEBHOOK_SECRET`/`--webhook-secret <SECRET>`（可选，`SecretString` 承载，`Debug`/`Display` 恒脱敏；`None` 即 `POST /api/v1/sync/trigger-path` 保持关闭（P2-1.3 已落地端点，返回 `404`），仅经 `expose()` 取明文做常数时间比较）。**空值语义**（与 `admin_token` 一致，不做 `trim`）：环境变量为空串 `""` 视同**未设置**（回落 TOML）；纯空白值（如 `"   "`）**算已设置**并覆盖 TOML，再在 `resolve()` 中按空白视同未配置（即清空了 TOML 的值）；非空值前后空白原样保留——P2-1.3 落地的 Webhook 鉴权据此对 header 取值做 `trim` 后与配置值逐字节比较（配置值不 `trim`），见 §7.2。`metrics_unauthenticated`/`VANE_METRICS_UNAUTHENTICATED`（默认 `false`，环境变量**只接受** `true`/`false`（大小写不敏感），`yes`/`1`/`on` 一律 `EnvVar` 报错，绝不静默回落 `false`；为 `true` 时 `/metrics` 免 Bearer，仅可在自行鉴权的可信反代之后启用；Phase 3 新增 `--metrics-unauthenticated <BOOL>` CLI 开关）。两者均为静态策略项：`SIGHUP` 重载后对下一请求生效，`metrics_unauthenticated` 与 `webhook_secret` 是否已配置会在 `StaticConfig` 的诊断摘要中显示（后者仅显示 `Some/None`）。

### 7.2 凭据加密、密文信封与控制面鉴权

- **主密钥优先级与派生模式**：
  - **优先级**：环境变量 `VANE_MASTER_KEY` 优先于数据目录密钥文件 `data_dir/master.key`（两者并存时启动打印明确覆盖告警）；
  - **高熵密钥模式（`kdf_mode = 0x01`，推荐）**：`VANE_MASTER_KEY` 以 `hex:`（64 位十六进制 = 32B）或 `base64:`（解码为 32B）开头，或未设置环境变量时首次启动在 `data_dir/master.key` 自动生成 `0600` 权限 32B 随机密钥文件（打印强告警日志），统一经 `blake3::derive_key` 派生子密钥（零启动延迟）；
  - **人工口令模式（`kdf_mode = 0x02`）**：`VANE_MASTER_KEY` 为无上述前缀的非空字符串时视为人工口令，经 `Argon2id` + 首次启动生成并持久化到 `data_dir/master.salt`（`0600` 权限，须同步纳入备份）的随机 16B Salt 派生子密钥，**不使用固定 Salt**。
- **二进制密文信封（存 `BYTEA`）**：统一格式为 `[version: 1B = 0x01][kdf_mode: 1B][nonce: 24B][XChaCha20-Poly1305 ciphertext + 16B tag]`，并绑定行级 AAD（`account_id` / `media_server_id`）防密文替换。解密前先校验 `kdf_mode` 与当前运行主密钥模式一致，若中途切换了密钥模式则直接快速报错（如 `MasterKeyModeMismatch`）提示迁移，不输出模糊的认证失败。
- **控制面与 Webhook 鉴权**：`:19799` 管理 API 强制启用 Admin Bearer 或可撤销浏览器会话鉴权，`POST /api/v1/sync/trigger-path` 使用独立 Webhook Secret，默认仅监听回环或内网地址。Compose 将可选的 `VANE_WEBHOOK_SECRET` 传入服务容器。Webhook Secret 由静态层 `webhook_secret` / `VANE_WEBHOOK_SECRET` / `--webhook-secret` 提供（`SecretString` 恒脱敏）；**未配置即该端点保持关闭**（无论请求携带什么，一律 `404 webhook_disabled`），绝不回落到 Admin Bearer 令牌（带 Admin Token 请求 Webhook 同样 `401`）。P2-1.3 落地细节：secret 可经 `Authorization: Bearer <secret>` **或** `X-Vane-Webhook-Secret: <secret>` 携带，取值 `trim` 后与配置值**逐字节常数时间比较**（配置值不做 `trim`，与 §7.1 的空白语义一致）；缺失/错误一律 `401 unauthorized`。端点前另有一道**进程级固定窗口入口限流**（`WebhookLimiter`，默认 30 次 / 60 秒），**先于密钥比较**：预算耗尽后即便密钥正确也返回 `429 rate_limited`（含建议等待秒数），窗口期满自动恢复。`[Phase 2]` `/metrics` 默认仍经 Bearer，仅当 `metrics_unauthenticated = true` 时免鉴权（只可在自行鉴权的可信反代之后启用）。
- **前置反代**：部署在反代之后必须配置 `trusted_proxy_hops`，拒绝盲信未验证的 `X-Forwarded-For`。

### 7.3 Phase 1 引导与 Admin API 最小端点清单（`:19799`）

Phase 1 无 Web UI，通过 `:19799` Admin API（可选薄 CLI 封装如 `vane auth 115`）完成全部首次引导与运维闭环：

- `GET /healthz`：存活与数据库连通性检查（唯一允许免鉴权的探针端点）
- `POST /api/v1/accounts/{driver_kind}/device-code` & `POST /api/v1/accounts/{driver_kind}/poll`（Phase 1 `driver_kind = 115`）：发起与轮询 115 OAuth 2.0 + PKCE 设备扫码授权。**契约（Wave 0 实测）**：`device-code` 返回 `{session_id, qrcode_content, expires_at}`，`qrcode_content` 为 115 返回的二维码**内容字符串**（由 CLI 终端渲染或前端生成图片，Vane 不依赖任何第三方二维码服务）；115 的状态接口是**长轮询**，Vane 以后台任务代为轮询并维护会话状态机（`pending` → `scanned`（status 1，等待手机确认）→ `confirmed`（status 2）→ 自动换取令牌；`status -1` / `state 0` → `expired`），`poll` 只返回 Vane 侧会话状态、**绝不同步透传长轮询**。
  - **账号创建时机**：`device-code` 阶段仅在进程内存短 TTL 缓存（如 10 分钟）暂存 `{session_id, device_code, code_verifier, account_name, target_account_id}`（服务重启重新扫码即可，不在 DB 留半成品脏行）；**仅当 `poll` 换回有效 Token 并加密成功后**，才新建 `accounts` 行（或凭 `target_account_id` 原地更新 `REAUTH_REQUIRED` 账号凭据）。
- `GET/POST/PATCH/DELETE /api/v1/accounts`：账号管理与限流/IP 作用域配置
- `GET/POST/PATCH/DELETE /api/v1/media-servers`：多 Emby/JF 实例与 Host/Port 路由管理。PATCH 在同一短事务中以 `SELECT FOR UPDATE` 读取当前行、合并请求字段、领域校验并完整写回；并发改名/停用、密钥/路由变更保留各自未覆盖字段，同字段以后取得锁的请求为准。并发删除先提交则返回 404；失败事务不推进路由修订。事务内不访问外部 HTTP，提交后才重载路由。
- `GET/POST/PATCH/DELETE /api/v1/sync-tasks` & `/api/v1/task-media-servers`：同步任务及 M:N 作用域绑定
  - **任务归属字段修改限制与共享锁（Phase 1 安全硬约束）**：`PATCH`/`DELETE /api/v1/sync-tasks/{id}` 必须与同步运行、删除审批共用同一任务级 `PgAdvisoryLockGuard`；**一旦任务已有任何 `media_files`、`sync_runs` 或 `pending_deletes` 记录，普通 `PATCH` 严禁修改 `account_id`、`remote_root_id`、`local_root`**（返回 `409 Conflict`，防止相对路径漂移误删目标目录下未受管文件；变更归属需另建任务或走独立迁移流程）。
- `POST /api/v1/sync-tasks/{id}/run` & `GET /api/v1/sync-runs`：手动触发与查看审计；FULL 必须明确传 `directory`（相对目录或 `/`），INCREMENTAL 不接受目录；暂停 FULL 只能手动同目录续扫（§6.1）
- `POST /api/v1/sync/trigger-path`：Webhook 定点入库（独立 `VANE_WEBHOOK_SECRET` 鉴权 + 入口限流，异步 `202`，契约见下方"装配与管理面落地约定"）
- `GET /api/v1/pending-deletes`、`POST /api/v1/pending-deletes/approve`、`POST /api/v1/pending-deletes/reject`：冻结删除审批
- **装配与管理面落地约定（T3.2，`vane all`）**：
  - `vane verify-restore` 是独立的恢复校验入口。它从环境读取数据库地址、数据目录和可选主密钥，使用仓储的行级解密与领域校验逐条检查账号及媒体服务器，并以 `RowAad::EventCookie(account_id)` 解密、校验全部事件源 Cookie（包括停用的事件源）。0019–0022 按实际迁移版本校验整理规则、预演、journal、初始 checkpoint/修订连续性/最新审计，以及完整完成请求与固定运行绑定；领域记录以每页 128 个 ID 遍历，旧 0020 OFFLINE 行不依赖 0021 控制列。错误只返回固定脱敏消息，不发起外部请求。该入口只读数据库和已有密钥文件，无需 Admin Token 或 115 App ID，不迁移、不清除取消标志、不恢复任何整理或同步派发。Compose 演练的隔离方式和命令见 [数据库运维 §6.1](database-baseline.md#61-compose-在线备份与隔离恢复演练)。
  - **启动顺序**：`CLI > VANE_* env > TOML > 默认` 解析（命令行非法即以退出码 `2` 失败：未知参数、缺值、值解析失败，绝不静默回落默认值）→ 结构化日志（`tracing` compact，`RUST_LOG` 可覆盖；配置 `Debug` 对 `DatabaseUrl`/`SecretString` 恒脱敏）→ `resolve_master_key`（`KeyWarning` 以 `warn!` 输出，绝不记录密钥）→ 连接池 + 迁移历史精确核对（Compose 先由独立 migrate 完成 DDL/授权；显式维护身份仍兼容启动迁移）+ `assert_server_capabilities`（PG 18 / `uuidv7()`）→ `vane_sync::reconcile_startup` → 驱动/限流器/引擎/解析器/代理状态 → 从 DB 装配 `ServerTable`（每个启用的 `media_servers` 行 + `task_media_servers` 作用域 + **全部**任务根 `task_roots`）→ 监听器：`:8097` 与每个 `media_servers.listen_port` 各自 `bind` 后以**真实端口**调 `proxy_router(port)`，`:19798` 为 `p_router(PRouteScope::Shared)`，`:19799` 为 Admin API；所有 `axum::serve` 使用 `into_make_service_with_connect_info` 并挂 `with_graceful_shutdown`。`media_servers.api_key_enc` 无法用当前主密钥解密的行只 `error!` 并跳过（其路由停用），绝不阻塞启动。
  - **`SIGHUP` 热重载**：`App::reload_config` 重新执行加载器，把新 `StaticConfig` 换入 `ArcSwap`，并同步 `ProxyState::set_config`（`ProxyState.cfg` 已升级为 `ArcSwap<ProxyConfig>`：`internal_bases`/别名、`trusted_proxy_hops`、`head_passthrough` 对下一请求生效）与 `SyncEngine::set_policy`（`SyncPolicy = SyncConfig + internal_base + aliases`，扩展名白名单等对之后开始的运行生效；进行中的运行沿用启动时快照）。监听地址、数据库、数据目录与主密钥仅在重启后生效（日志提示）。Admin API 的 Bearer 令牌从**实时**配置读取，`SIGHUP` 即可轮换；`webhook_secret` 与 `metrics_unauthenticated` 同为实时读取的静态策略项（P2-1.1），`SIGHUP` 后对下一请求生效。加载失败时保留运行中配置并 `error!`。
  - **Admin API**：管理 API 经 `require_bearer` 中间件（常数时间比较）。`POST /api/v1/accounts` 返回 `405`——账号只能由 `POST /api/v1/accounts/115/device-code` + `poll` 创建。设备码会话存于进程内存（TTL 10 分钟、每 3 秒长轮询、最多容忍 20 次传输错误）：`device-code` 调 `start_device_auth` 后 `tokio::spawn` 后台 `poll_device`，状态机 `pending → scanned → confirmed → exchanged(account_id) | expired | failed(error)`，`poll` 只读内存状态并返回 `qrcode_content`（仅未确认时）；确认后由后台任务 `exchange_device_token` 并**仅在换回有效 Token 后**落库：无 `target_account_id` 时 `Account::register` + `accounts::insert`，有则 `accounts::reauthorize`（同一短事务内原地替换凭据、`token_version + 1`、状态回 `ACTIVE` 并清掉 `account_quota_states.refresh_cooldown_until`，不建新行）。无 `target_account_id` 时在发起设备码**之前**先查 `accounts::get_by_name`，名称已被占用直接 `409`，不浪费 115 登录名额。`PATCH /api/v1/accounts/{id}` 先校验全部字段（`name` 非空、≤128 字符且不含控制字符并与现有账号不重名（`409`）、`status`/`ip_scope` 枚举、`quota_config` 全部 8 个键的范围（P2-1.1：`list_qps`/`downurl_qps`/`qpm`/`qph`/`p0_reserve_ratio`/`p2_max_hour_utilization`/`sync_cooldown_secs`/`playback_cooldown_secs`，PATCH 任一键出现即以**库中现值**补齐其余键后经 `RateLimits::from_params` 整体校验；响应 `limits` 对象与 JSONB 列同形、扁平 8 键）在单个短事务内以 `SELECT FOR UPDATE` 读取、合并并一次写入，字段错误或唯一约束冲突均不留部分提交。`status` 仅接受 ACTIVE/DISABLED，显式设置 REAUTH_REQUIRED 返回 400；当前已为 REAUTH_REQUIRED 时，启用和停用均返回 `409 reauth_required`，避免先停用再启用绕过授权；已过期的 DISABLED 账号不能直接启用。事务提交后立即 `governor.configure`，新策略对**下一次放行**生效（含进行中的同步与播放取链，无需重启或 `SIGHUP`，§5.3）。**请求为扁平形态**（配额键直接位于顶层，而非嵌套在 `limits` 下）：任何未知键（典型为照响应形状误发的 `{"limits": {...}}`）一律 `400 bad_request` 并点名键名、零写入，绝不静默 `200`。`DELETE /api/v1/accounts/{id}` 在仍有任务引用时返回 `409`。
  - **`sync-tasks` 规则**：任务根禁重叠，有运行/文件/待审批记录后归属字段不可改；修改/删除通过 try-lock 获取任务锁，争用立即返回 `409 task_busy`，普通成功/失败均显式解锁。`cron_expr` 非空写入返回 400，保存任务时清理旧全量计划。`incremental_cron_expr` 保留三态 PATCH 与 5/6/7 段 Cron 归一化；只读 `incremental_watermark` 不允许 PATCH。`/run` 不带目录的 FULL 返回 400；明确 `directory` 后以 try-lock 准入，锁忙返回 409；停用任务需 `force`，否则返回 `409 task_disabled`。受理前持久化运行与初始断点，返回 `202 {status, task_id, run_id, mode}`；`status` 为 `started` 或 `resumed_paused_run`，`mode` 为实际新建或恢复的运行模式，`run_id` 可立即查询。FULL 的暂停目标与请求不一致返回 409，不隐式执行其他扫描范围。其他运行/审批、绑定与目录接口维持原有授权及版本保护。
  - **内置调度器**：每 30 秒巡检账号状态和同步冷却，仅派发增量 Cron、可恢复的非 FULL 运行，并启动不会重入的事件队列工作器。FULL（含旧版暂停运行）不自动派发；暂停 FULL 会占住任务的恢复优先级，需手动继续或停止。旧全量 Cron 槽始终为空。增量表达式热重载、清空即移除缓存，仍使用同一任务锁避免重入。
  - **`POST /api/v1/sync/trigger-path`（P2-1.3）**：请求体 `{"task_id"?: uuid, "path": string, "force"?: bool}`。`path` 为**远端目录**：相对任务远端根（`validate_relative_path` 规则，不允许空、`.`、`..`、空段或结尾 `/`），或以 `/` 开头的**绝对远端路径**（须等于或位于该任务 `remote_root_path` 之下，允许末尾斜杠，路径中间空段返回 `400`；等于根本身则 `400` 提示改触发 `FULL`）。省略 `task_id` 时 `path` 必须是绝对路径，由所有远端根包含该路径的任务中**根最长者**定位（`/media/movies` 的任务比 `/media`、`/` 的任务更精确地拥有 `/media/movies/x`）；最长者并列（典型为两个账号的同一目录）无法区分 → `400` 要求点名 `task_id`，无任务覆盖 → `404`。处理顺序：入口限流（`429`）→ 独立 secret 鉴权（`404` 未配置 / `401`）→ 路径与任务解析（`400`/`404`）→ `enabled = false` 且无 `force` → `409 task_disabled` → 受理时取得任务锁并交给后台运行（被占用 `409`）→ 若存在暂停 FULL 则返回 `409`；其他 `PAUSED_COOLDOWN` 运行则续扫并返回 `202 {"status":"resumed_paused_run","task_id","run_id","path","mode":"实际恢复模式"}`（优先续扫规则，目标留给下一次调用）→ 否则经 `RunRegistry` 后台执行定点入库 并立即返回 `202 {"status":"started","task_id","run_id","path","mode":"PATH_TRIGGER"}`；运行结果经 `GET /api/v1/sync-runs` 查看。
  - **优雅停机**：`SIGTERM`/`SIGINT` 后先以同一互斥门关闭同步运行和取链后台任务准入，再通知监听器、调度器与预热生产者退出。信号时刻起只有一个 5 秒截止时间，等待全部生产者、监听器、已接受的后台任务、最后配额写回及连接池关闭均共享该预算，不逐层重新计时；超时异步任务 `abort` 后仍须 join，刷新通知工作器取消并 join 自己的 HTTP 子任务。准入关闭后，即使此前等待 DB 的生产者恢复，也不能新增后台工作；已预约的新 RUNNING 行在持任务锁时记 ABORTED_ERROR，暂停运行保留原状态，管理请求返回 `503 shutting_down`。`active` 与生产者槽位由在派发前创建的 Drop 守卫维护，拒绝派发、完成与取消均释放。取消仍遵守文件操作锁租约：已开始的 blocking 文件操作须完成后才释放其任务锁；协作式取消和阻塞系统调用不构成硬实时退出承诺。Token 刷新的独立排空与加密恢复边界见 §5.1。`vane healthcheck [--url]` 供容器 `HEALTHCHECK` 调用。注意 Docker 把经 API 的 `docker kill/stop` 视为手动停止，`restart: unless-stopped` 不会自动拉起（真实崩溃/OOM/守护进程重启才会）；演练强杀重启需随后 `docker compose up -d`。

---

### 7.4 Phase 2 运维指标

控制面 `GET /metrics` 提供 Prometheus 0.0.4 文本。默认使用实时 Admin Bearer，`metrics_unauthenticated` 仅影响该路径。驱动调用以固定操作、错误类别和已知错误码统计；配额区分 P0/P1/P2，代理分别记录内部和客户端入口。首次运行前按账号回退到库内保存的配额快照；无样本的 gauge 族省略。Token 的 `refreshed` 仅计成功持久化的新凭据，写入冲突与暂存分别计数。计数器在进程重启后重置。账号运行态使用配置的账号 UUID，标签禁止路径、播放键、文件 ID、客户端 IP 和凭据。

### 7.5 管理 Web UI 与运维接口

访问控制面根路径打开管理台。静态页面与脚本可匿名加载，管理 API 逐请求校验 Admin Bearer 或可撤销的浏览器会话。登录用令牌换取 HttpOnly Cookie；刷新恢复，最长 12 小时、空闲 2 小时到期，注销、令牌轮换或 core 重启后失效。Origin / CSRF、凭据隔离与媒体代理过滤契约见 [浏览器会话](../browser-sessions.md)。115 二维码在浏览器本地生成，定点入库表单单独接收 Webhook Secret，提交时清空输入框，离开联调页签后丢弃表单与密钥；202 的优先续扫作为正常受理提示。扫码状态查询遇到临时网络或服务错误会退避重试，直至会话截止。

- 总览的近期运行按任务和运行序号展开，显示起止时间、耗时、失败目录数和该次运行保存的文件统计。旧运行缺失的统计保留为空。
- 删除审批按任务分组。全选仅选中当时显示的条目，每次批准或驳回都显式提交该任务的所选 ID。审批深链显示任务筛选，可一键查看全部；切换或清除任务筛选时重置分页与选择。批准与驳回共用当前任务的提交锁，处理中同时禁用两按钮，其他任务可独立操作。默认逐条复核远端；跳过复核的批准需再次确认。回执分别列出已处理、远端重现撤销、记录已变化并跳过与仍待审批的数量。
- 任务编辑页提供 MediaInfo 定时预热设置和状态查询：默认关闭，UTC Cron、低速间隔和每轮检查上限；接口为 `GET/PUT /api/v1/sync-tasks/{id}/prewarm`。该项为已确认的 Phase 3 范围，协议实测、完整性判定、P2 让步与恢复契约见 [MediaInfo 预热](../mediainfo-prewarm.md)。
- **封板后的面板补全（2026-12-03）**：账号页面支持改名、启停和删除，关联任务未删除时禁用删除按钮，服务端继续校验依赖。失效账号通过重新授权恢复；配额采用中文字段名及范围约束。任务页面支持删除预算（视频/元数据分别配置数量上限、比例起算数量和百分比）、连续缺失次数、文件名字节上限及逐文件落盘同步。`has_records=false` 的任务允许修改账号与根目录，已有记录时锁定归属字段；19 位远端 ID 始终以字符串提交。删除任务需输入名称确认，明确清除数据库管理记录、运行历史、绑定、预热和待审项，保留本地与网盘文件；失去管理记录的播放链接可能失效。停用任务手动运行需确认并显式传 `force=true`，不改变定时启用状态。
- **计划与刷新**：增量及预热提供常用 UTC Cron 预设（含北京时间每日/每周时间），保留自定义表达式；全量改为手动选择目录。壳层只常驻轮询 `/api/v1/overview`，默认 10 秒，可改为 30/60 秒或关闭；各页仅对挂载资源独立查询和轮询，隐藏标签暂停，离开页面取消请求和定时器。请求序号隔离过期响应，刷新失败保留上次快照并提示过期。写操作仅锁定本地动作，成功后刷新相关资源与总览；账号、媒体服务器、任务和预热统一通过受控草稿保护未保存输入，保存后以服务端归一化返回值重置基线。总览配额随全局刷新间隔更新，离开总览即停止；展开的活动运行仅在开启自动刷新时每 2 秒读取，关闭后保留首次读取和手动刷新。扫码授权流程轮询、事件等待时长及冷却倒计时独立于自动刷新设置。事件等待时长每 15 秒更新，关闭自动刷新仍可增长。
- **编辑与动作反馈**：目录浏览器打开即读取网盘根或任务限定根，切换根/账号及关闭时取消在途读取并隔离过期响应；仍提供手动重读。数字输入以字符串保存草稿，允许清空重输，提交时才校验转换为数字，合法零值预算保留。增量运行与目录扫描使用各自局部防重入锁。账号状态颜色统一为正常（绿）、停用（中性）、需重授权（红）；时间与冷却提示使用统一中文格式。
- **运行记录页**：按任务、状态、模式在服务端筛选，每页显示 20 条并多取 1 条判断下一页，支持上一页和回到最新。`GET /api/v1/sync-runs` 继续返回数组，新增可选 `status`、`mode`、`before=<run UUID>`；沿用 `task_id` 和 `limit`（默认 20、范围 1–200）。状态/模式须为领域枚举，非法值或游标格式返回 400。全局及任务查询统一按 `(started_at DESC, id DESC)` 排序，`before` 以该运行在库内的起始时间和 ID 排他分页；新运行不推动旧页，游标不存在时返回空数组。筛选变化回到首页，过期查询响应不会覆盖新筛选结果。运行列表和单条详情展示已持久化采样；实时阶段与失败项见 §7.7。
- **节点与运维页**：展示服务版本、数据库状态和 `GET /api/v1/nodes` 的活跃 proxy、最近心跳与快照标识；独立读取失败不影响其他页面，保留旧节点列表并明确提示。90 秒心跳过期的节点由服务端移除，单体部署可为空。页面同时给出告警、Webhook、内部隔离、指标与备份演练的配置入口说明。日常策略可从全局设置保存，监听、凭据与其他启动配置由部署环境管理；备份/恢复仍通过 [运维脚本](database-baseline.md#61-compose-在线备份与隔离恢复演练) 执行。
- **全局设置**：提供 App ID、通知格式与测试、结构化有序播放规则、域名直链改写和历史保留，显示数据库/启动来源与本机及活跃 proxy 的应用确认。保留草稿、局部防重入、恢复/清理确认和通知凭据留空保留；契约见 [日常策略设置](../admin-policies.md)。
- **规则样例试跑**：任务高级设置与播放规则编辑器可使用未保存草稿，调用受管理鉴权/CSRF 保护的 `POST /api/v1/previews/sync-filter` 和 `/api/v1/previews/playback-rules`，复用生产领域求值展示原因或首条命中。只计算本地样例，不查数据库/上游、不修改业务状态；接口界限与非 Dry-Run 边界见 [规则试跑](../rule-previews.md)。
- **日志页**：`#/logs` 与运行记录独立，Admin 鉴权保护的 `GET /api/v1/logs` 展示服务事件及播放访问日志，支持类型/最低级别/节点/关键词筛选、游标分页与暂停刷新。`vane-server` 在 tracing 输出旁采集已审核消息及安全字段，本机内存上限 2,000 条；独立 proxy 经 Sidecar Token 保护的 `/internal/v1/proxy/logs` 每 5 秒上报最近 200 条的替换快照，core 上限 64 节点，90 秒标记过期、1 小时淘汰。响应禁止缓存，不引入数据库、Docker socket 或基础设施反向依赖；不保存任意原始文本和凭据。完整契约与保留边界见 [Web 日志面板](../operations-p2.md#web-日志面板)。
- **播放失败诊断**：`#/playback` 与 Admin 鉴权保护的 `GET /api/v1/playback-failures` 复用上述缓存，仅展示时间窗口内的 HTTP 4xx/5xx 播放请求。支持节点/实例/任务/阶段/入口/状态筛选及独立于分页的缓存汇总，按固定原因给出建议并关联日志、绑定校验后的部署自检与托管文件管理。无新存储和上游请求，不把缓存计数当作历史失败率，不推测 302 后的客户端/CDN 结果；完整契约见 [播放失败诊断](../playback-diagnostics.md)。
- **网盘目录选择**：`GET /api/v1/accounts/{id}/directories?parent_id=0&offset=0&limit=100` 返回 `current`、`breadcrumbs`、`directories`（均包含字符串 `id/name/path`）和字符串或 NULL 的 `next_offset`。仅管理员可调用；只读取 ACTIVE 账号，limit 1–200。祖先链必须完整包含网盘根与目录本身，路径段、重复 ID 和分页进度均校验，无法确定路径则拒绝。只向面板暴露目录，不返回文件取链或凭据；含文件的空目录页仍按原始列表翻页。每次查询及授权重放都占用 P1 列举配额，配额排队最多 3 秒、单次请求最多 30 秒；上游 429 开启同步冷却，错误响应使用脱敏提示。新建/尚无记录任务可通过选择器填写根目录，手动字段仍保留。
- **停止当前同步**：`POST /api/v1/sync-runs/{id}/cancel` 按运行 ID 请求停止 RUNNING / PAUSED_COOLDOWN，返回 202；已结束返回 409，不存在返回 404。列表增加只读 `cancel_requested`。请求持久化后，目录请求及其配额等待可中断，授权轮换与页事务先完成；写入、移动、删除在当前完整文件操作结束后检查停止标记，不强行打断写前意向流程。已完成操作和缺失计数保留，不回滚。最终写入 `CANCELLED`、清理断点/暂存并释放任务锁，不推进水印、不续扫；启动对账也优先结束残留停止请求。结束事务与停止请求按审计行串行化，已受理的停止不会被正常完成覆盖。停止不修改任务开关与 Cron，下一定时槽仍可开启新运行。总览、任务页与运行历史提供停止按钮及确认说明。
- **立即预热一次**：`POST /api/v1/sync-tasks/{id}/prewarm/run` 返回 202 与预热视图，持久化 `manual_requested` 后交给现有工作器；不存在任务 404，任务停用/账号非 ACTIVE/无媒体绑定/已有排队或运行中预热返回 409。使用已保存策略（无配置时为默认值），连续手动请求仍等待上轮结束后的间隔，错误终态至少退避 5 分钟；保留定时开关，在同一 Prewarm 锁、代次防护、P2 让步、间隔与检查上限下执行，进程重启可续行。达到 COMPLETED/PARTIAL/ERROR 后清除单次标记，定时关闭时 next_run_at 归空。保存配置会取消旧单次请求及其后续探测；已经发送的上游请求可能完成。
- `GET /api/v1/accounts` 与 `GET /api/v1/accounts/{id}` 包含只读 `quota_state`，其中列出同步、播放、刷新冷却期限和 `window_snapshot`。优先使用当前进程中的分钟/小时水位与熔断状态，无进程状态时读取最近持久化快照。
- 兼容端点 `GET /api/v1/sync-tasks/{id}/conflicts?after=<uuid>&limit=50` 返回 `items` 和下一页游标 `next`，每页最多 200 条，包含创建冲突、移动冲突和冻结待审三类。
- 管理台基于 React、TypeScript、Vite、Tailwind CSS v4 与 Lucide。前端改动后在 `web/` 执行 `npm ci --ignore-scripts`、`npm run typecheck`、`npm run lint` 和 `npm run build`。安装一次 `npx playwright-core install --only-shell chromium` 后，`npm test` 用离线 API 响应对构建产物运行浏览器回归。`npm run test:e2e` 另行通过 ignored Rust 夹具连接真实控制面、同步与播放代理和临时 PG18，覆盖入库、授权 302 及缓存后的无权拒绝；仅外部 115/Emby/CDN 使用协议 Mock，前置条件与边界见 [贯通回归](../browser-e2e.md)。Rust 嵌入 `web/dist`，纯 Cargo 构建可直接使用随源码提交的产物。Docker 构建从锁文件重建资源后再编译服务。

**控制台重构补充（2026-12-03）**：

- Hash 路由支持 `#/overview`、`#/accounts/:id/{overview|auth|settings}`、`#/servers/:id`、`#/tasks/:id/{sync|settings|media}`、`#/files?task_id=…&status=…`、`#/approvals?task_id=…`、`#/runs?task_id=…&run_id=…` 和 `#/operations`；列表保留无 ID 路由，服务器/任务使用 `new` 创建。返回、前进、告警跳转与受理运行定位不丢参数。
- Admin API 返回 401 时中止当前会话的全部请求，卸载页面/轮询，丢弃内存会话元数据并返回登录提示。登录/恢复和独立 Webhook Secret 调用不触发全局退登。管理员令牌与会话 ID 不写 localStorage / sessionStorage；会话 ID 由 HttpOnly Cookie 承载，仅 `vane_theme` 保存浅色/深色/跟随系统外观偏好。
- 原生 `<dialog>` 承载扫码弹窗、普通确认、输入任务名删除确认及跳过远端复核的单次高危确认；操作反馈用可关闭 Toast。移动端为导航抽屉。确认弹窗随管理员会话销毁，401 会取消待确认操作并恢复可交互的登录页。全站统一采用 Tailwind v4 工具类；`style.css` 只保留主题令牌和基础设置，公共控件及重复结构由薄 React 组件封装，禁止新增全局组件皮肤或动态拼接工具类名称。CSS 编译为静态单文件，保持严格 `style-src 'self'`，不添加内联脚本；具体维护约定见 [前端说明](../../web/README.md)。
- `GET /api/v1/overview` 返回 health（status/database/version/uptime_secs）、counts、alerts、最近 10 条轻量 recent_runs。counts 的账号/服务器/任务总数、需重授/临期、活跃运行、待审、冲突、事件积压/待核对/覆盖缺口及 alerts.count 均为十进制字符串；最近运行不包含完整 progress、issues、checkpoint 或统计数组，展开时读取单条详情。
- `GET /api/v1/sync-tasks` 及单条查询增加只读 summary：active_run（id/run_seq/mode/status/cancel_requested/started_at）、server_count、conflict_count、pending_delete_count、events_pending、events_needs_review；计数均为字符串。单条摘要限定任务范围；has_records 与既有归属锁定契约一致。
- 账号列表固定 3 次查询（账号、配额、事件聚合），任务与服务器列表各 2 次，待审列表 1 次，查询次数不随实体数量增长；聚合仓储位于 `vane-db::repos::console`。`GET /api/v1/media-servers/{id}` 提供单条视图，沿用脱敏输出。
- `GET /api/v1/pending-deletes` 保留数组响应，支持 task_id、after UUID 排他游标、limit（默认 200，钳制 1–500），按 UUID 升序；expected_row_version 为十进制字符串。前端按 200 项翻页，全选仍仅选择当前已展示条目。
- 媒体服务器、任务、运行、Webhook、审批及绑定写 DTO 拒绝未知字段；账号仍使用扁平配额字段与显式未知键校验。错误码区分 unauthorized、task_busy、task_disabled、reauth_required、account_has_tasks、root_overlap、ownership_locked、stale_selection、rate_limited、upstream_unavailable、webhook_disabled。
- 后端按资源拆为 `admin/`，`crate::admin::router` 签名不变；媒体库发现和自检共享无重定向 HTTP 客户端，连接超时 3 秒、总超时 10 秒。无新增数据库迁移；部署重建嵌入的 `web/dist`。实现与验收索引见 [控制台重构记录](../history/validation/console-refactor.md)。

**控制台状态一致性修复（2026-12-05）**：

- 运行深链仅在初始筛选的首页补充关联记录，额外记录不占用正常 20 条分页位置；切换筛选或翻页后解除补充，游标继续取正常页尾。运行、托管文件、删除审批的历史页暂停自动刷新，允许顶栏手动刷新；审批多取 1 条（`limit=201`）判断后续页，仅展示和选择前 200 条，无后续页的首页不显示分页栏。
- 查询错误、快照与加载状态按请求路径隔离；总览明确区分账号加载、读取失败和空列表，并显示任务查询错误。托管文件的单文件修复按文件所属任务启用状态授权，全部任务视图可操作单文件；批量选择仍要求指定一个启用任务。文件大小统一用 BigInt 格式化，详情保留原始字节数。
- 保存表单的草稿与独立 API Key 输入参与离开保护：切换页签/路由、链接跳转、浏览器前进后退及主动退出前确认丢弃；浏览器关闭/刷新使用原生提示，401 不受守卫阻拦。弹窗期间追加的历史移动在确认结束后统一恢复，保留初次请求的目的页；可信历史项按实际步差移动，未标记项或恢复事件缺失时原位恢复 URL 并重建历史序列，避免方向猜测与锁死。媒体服务器草稿保存前禁用测试连接/读取媒体库；端口采用带数字键盘提示的文本输入，保留非法草稿，非空时校验 1–65535 整数。已锁定任务显示所属账号；计划保存后根据归一化表达式更新预设选择。
- 媒体库绑定响应全局手动刷新且保留草稿；每台服务器的读取库动作独立防重入，不重载任务/总览。事件队列单条与批量动作共用提交锁，部分跳过只反馈一次处理结果并刷新一次相关资源。
- 云下载局部轮询服从全局关闭设置，开启时取全局间隔与 15 秒的较大值。添加结果不确定时保留同批次提交保护，管理员刷新核对后可点击“确认未重复，允许重新提交”解除保护，再主动提交同一批链接；该按钮本身不发送添加请求，仅在当前链接和目录仍与原提交批次一致时显示，改回原批次仍受保护。

**控制台上手引导（2026-12-05）**：总览按 App ID、账号、媒体服务器、任务、绑定与首次扫描展示初始化检查清单，所有条件已满足后隐藏；设置或任务未读到时不判定完成。检查沿用 `has_records`（已有运行或文件记录），不代表一次成功的全量扫描。新建服务器直接进入详情测试连接，新建任务进入同步页，提示绑定媒体服务器后手动扫描 `/`；增量只补近期新增，不代替首次入库。任务摘要展示未绑定、事件积压/待核对与删除待审入口。侧边栏核心配置按初始化顺序排列。此轮仅消费既有接口，保持主题与 CSP。

**控制台信息聚焦（2026-12-05）**：页头合并刷新控件与更新时间，详情返回入口并入标题栏；移动导航固定浮层，不挤压内容。状态徽章采用统一语义色，导航角标说明异常/活动计数，含账号事件覆盖缺口与任务待核对事件。账号列表仅显示授权、事件开关和分钟配额摘要，资料及云下载配额只在详情概览读取；关联任务可直接新建并预选当前账号。总览、任务和服务器详情展示播放分流观测，已知实体使用名称，无法关联时保留未知提示与 ID。播放诊断默认折叠统计范围说明。运维页支持 `#/operations/{diagnostics|webhook|nodes|reference}` 深链，默认自检兼容原查询参数，服务信息显示运行时长，参考页直接展示配置表。切换运维页签保留键盘焦点与任务列表查询；自检查询参数变化时重置局部表单，按深链重新选择任务和媒体服务器。

**控制台表单与操作细节（2026-12-05）**：账号 IP 作用域显示中文含义及原值，八项配额/冷却参数默认折叠，提交遇到非法值时自动展开并聚焦字段；媒体服务器表单提供连接与路径映射示例，详情展示已绑定任务，删除区域位于关联任务与播放观测之后，删除确认说明绑定数量。预热开关集中在计划字段之前；目录列表限高滚动，面包屑分隔，单页隐藏分页。审批页提供与 URL 同步的任务筛选，分组计数仅指本页，驳回说明保留文件并开启删除保护。事件列表采用分隔行，关联运行可直达任务及运行筛选；自检选项标识绑定状态，未知时不假定未绑定。Toast 支持选择复制。统一媒体服务器、已停用、上报超时和运行模式标签。

**控制台视觉与信息架构重构（2026-12-06）**：管理台一级导航收敛为 6 个职责对称的工作区（`#/overview`、`#/tasks`、`#/storage`、`#/media`、`#/activity`、`#/settings`），同时透明兼容原有 `#/accounts`、`#/accounts/:id/offline`、`#/downloads`、`#/settings/drivers`、`#/servers`、`#/playback`、`#/runs`、`#/files`、`#/approvals`、`#/logs`、`#/operations` 路由并新增 `⌘K / Ctrl+K` 全局命令面板。「存储」工作区以顶部 3 页签统一承载 `存储源`（按驱动类型选择接入流程，115 App ID 未配置时保留弹窗快捷补填）|`云下载`（按驱动能力筛选目标源、支持一键选用同步任务目录与「脚本接入参数」脱敏复制抽屉）|`驱动配置`（115 OpenAPI App ID 等驱动级全局配置）；新建任务整合为 3 步向导（串联任务创建、媒体库绑定与 MediaInfo 预热）；媒体服务器页新增「生效代理路由预览」按 `Host 优先 → 端口兜底` 高亮实际命中与潜在抢占；运行明细、托管文件实盘核对与播放失败详情采用右侧滑出抽屉。`GET /api/v1/sync-tasks` 及单条查询的只读 `summary` 向后兼容地增补 `bound_servers`（`[{id, name, server_kind}]`）、`prewarm_enabled`、`prewarm_auto_new`、`prewarm_manual_requested`、`prewarm_status` 与 `prewarm_automatic_pending`（十进制字符串），无表结构迁移。详情见 [控制台重构记录](../history/validation/console-refactor.md)。

### 7.6 无人值守告警

2026-12-04 P1 增加 Telegram/飞书/企业微信/钉钉/Bark/Gotify 原生格式、业务回执与收件人配置，见 [发送配置](../operations-p1.md#原生通知)。下文 HTTP 2xx 即成功仅指默认 `webhook` 格式。

在 Compose 的 `.env` 设置 `VANE_ALERT_WEBHOOK_URL` 后重建服务，或在配置文件设置 `alert_webhook_url` 后发送 `SIGHUP`。空值默认关闭。接收端支持 HTTP(S) JSON POST。地址可在路径或查询串中携带接收密钥，配置摘要与发送失败日志均省略地址。入站定点同步继续使用独立的 `VANE_WEBHOOK_SECRET`。

启用时，后台工作器启动即检查 PostgreSQL，完成一轮后每隔 60 秒检查仍待处理的事项。每条消息包含 `event`、`entity_type`、`entity_id`（UUID 字符串）、`entity_name`、`observed_at`（RFC 3339）与中文 `action`。

| event | 条件 | 附加字段 |
| --- | --- | --- |
| `refresh_token_expiring` | `ACTIVE` 账号的 Refresh Token 剩余 0 至 30 天（不含已过期） | `expires_at` |
| `reauth_required` | 账号进入 `REAUTH_REQUIRED`，需要重新扫码授权 | `expires_at` |
| `pending_deletes` | 同一任务仍有待审批删除，整批汇总 | `pending_count`，当前待审总数 |
| `event_auth_required` | 115 事件 Cookie 失效（AUTH_REQUIRED），采集自动停用 | 无 |
| `event_coverage_gap` | 事件源有未确认的 24 小时观察缺口 | 无 |
| `event_needs_review` | 任务存在待核对事件提示 | `pending_count`，当前待核对总数 |

事件告警及 Prometheus 事件/预热指标见 [P0 运维闭环](../operations-p0.md)。缺口在每轮事件调度的采集之前检测，覆盖持续失败、从未成功采集和停用的已配置源；创建、完整采集或管理员确认开始新的观察窗口，部分采集不推进。恢复完整采集不清除历史缺口。

HTTP 2xx 表示接收成功；同一事件和实体随后冷却 24 小时，仍待处理才再次提醒。接收端响应超时为 5 秒，传输错误、408、429 与 5xx 最多发送三次，重试间隔为 1 秒、4 秒。其余 HTTP 状态结束本轮，重定向也不会携带消息跳转。发送失败或进程在发送时退出，领取 15 分钟后可重新投递仍未解决的事项。远端已接收但回执丢失时可能收到重复通知。领取与登记回执各自使用短 SQL 语句，投递在独立后台工作器执行。停用或更换接收地址可热重载，已领取事项沿用其数据库冷却期限。

示例消息：

```json
{"event":"pending_deletes","entity_type":"task","entity_id":"019ea40d-5810-7000-8000-000000000001","entity_name":"Movies","observed_at":"2026-12-02T08:00:00Z","action":"在管理台的删除审批页面核对该任务的冻结条目。","pending_count":32}
```

### 7.7 部署自检与运行详情（封板后补充，2026-12-03）

本轮确认范围为部署自检和同步运行详情，不改变已封板的 `v0.3.0` 标签。部署须从包含本轮源码和前端产物的版本重新构建；启动自动执行 `0007_run_progress.sql`。

**部署自检**入口在「节点与运维」。`GET /api/v1/sync-tasks/{id}/diagnostic-samples` 返回最近 30 个 ACTIVE 视频样本的数据库 UUID 与本地相对路径。`POST /api/v1/sync-tasks/{id}/diagnostics` 接收：

```json
{
  "media_server_id": "UUID",
  "sample_id": "可选的媒体文件 UUID",
  "item_id": "可选的 Emby / Jellyfin 条目字符串 ID",
  "playback": {"proxy_base": "https://media.example.com", "user_token": "本次临时用户令牌"}
}
```

可选字段不用时省略；`playback` 整体可省略。必须持 Admin Bearer；资源不存在返回 404，非法参数及跨任务/非活跃视频样本返回 400。同一路由实例最多同时执行两次自检，繁忙返回 409。结果为 `task_id/media_server_id/checked_at/checks[]`，每项包含稳定 `id`、标题、`PASS | FAIL | WARN | SKIP`、说明与处理建议。未验证项不会计作通过。

- 检查数据库与配置读取、网盘账号 ACTIVE 状态、任务绑定、媒体服务器启用及当前代理路由授权范围。绑定媒体库通过上游 `Library/MediaFolders` 验证，媒体服务器 API Key 只发送给已配置上游。
- 挂载检查使用任务锁与 `RootDir` 的 NOFOLLOW 目录句柄，仅排他新建 Vane 临时文件，验证写入、fsync、读取和清理，不创建配置根目录，不覆盖任何已有文件。任务正忙时标为待确认；网络阶段释放任务锁且没有开放事务。常规文件读取使用 NONBLOCK 并限制字节数，管道、符号链接及超限样本均拒绝。
- 样本须属于当前任务且为 ACTIVE 视频；只通过 dirfd 读取已登记 STRM（最多 8192 字节），检查 URL 属于当前 internal_base / 别名及其 driver/play_key 与登记一致，响应不返回 STRM URL 或 CDN 签名。
- 通过媒体服务器 `Items` 查询最多 100 项；默认按样本文件名搜索，可指定条目 ID。仅精确匹配本地路径、现有 `path_prefix_map`、唯一任务归属与播放源的条目可用于播放验证。未找到时标为待确认，不推断映射错误；提示先扫描媒体库或填写准确条目 ID。
- 内部入口检查从 **core** 访问样本 STRM URL；严格隔离下 404 记为待确认，可能是 core 来源不在媒体服务器的 CIDR 范围。可选用户播放检查从 core 访问管理员指定的实际代理地址，通过临时媒体用户令牌请求匹配条目的 `GET .../Videos/{id}/stream?Static=true`，带单字节 Range 并在获得响应头后丢弃响应。只把有效公网 Location 的 **302** 记为通过；200/206、鉴权拒绝、无效 Location 均失败，绝不以服务器 API Key 替代用户令牌。
- 所有请求禁跟随跳转，连接最多 3 秒、单次请求最多 10 秒，JSON 最多 2 MiB；不读取视频正文，不验证 CDN 下载，也不能代表实际播放设备或媒体服务器容器的网络。用户令牌在提交后从表单清空，不进入数据库、日志、报告或浏览器存储。源响应体、请求错误详情及签名 Location 不进入报告。

**运行详情**：`GET /api/v1/sync-runs/{id}` 返回与列表相同的单条运行结构（不存在 404）；两者新增可空 `progress`。历史记录尚无采样时为 null。同步工作在运行自身 future 内每秒采样并持久化一次，暂停/停止/结束时额外采样；观测失败最多等待 2 秒并跳过，不能中断当前文件意向。没有脱离运行生命周期的写入任务，停止或重启后不会有旧写入者覆盖续扫进度。

- 阶段 `LISTING / RECONCILING / MATERIALIZING / DELETING / FINALIZING / PAUSED / FINISHED`；并发目录请求各自登记活动，涵盖配额等待、授权刷新、退避、下载和文件操作。`updated_at` 为采样时间；进度只用于观测，断点、删除门控、停止及水印继续由既有独立字段决定。
- 文件处理阶段提供 `processed_files/total_files`；扫描不猜测总量或百分比。`stats` 在运行中持续更新，正常冷却续扫保留暂停前累计值。崩溃可能丢失最后一次采样后的统计，恢复正确性仍由页事务保证。
- 失败/冲突项只保存类型化原因、字符串远端 ID、相对路径及时间，不复制原始错误、Token、URL 或 HTTP 响应体。保留最近 100 项并给出 `dropped_issues`；活动最多展示 16 项，路径/ID 显示文本去除控制字符并限制长度。可定位目录列举失败、深度限制、文件操作失败、下载未完成及创建/移动冲突等。
- 总览与运行历史展开详情后默认每 2 秒更新。隐藏页面、全局自动刷新关闭或写操作期间停止轮询，终态停止重复读取；手动刷新仍可用。失败保留上次数据，运行中超过 15 秒未采样提示检查服务；切换运行/页面时丢弃旧响应。后端状态优先于最后一次阶段采样（例如启动对账后不可把旧活动显示为仍在执行）。

离线验证覆盖真实本机代理路由、用户鉴权拒绝、样本映射、无凭据报告、运行中读取、停止后的终态、续扫计数、文件冲突与管道拒绝，以及面板刷新、临时令牌清空和切换任务后的旧响应隔离。

---

### 7.8 托管文件管理与定点修复（封板后补充，2026-12-03）

管理台新增「托管文件」：按任务、状态、文件类型和路径/网盘文件 ID 查询，稳定游标分页；详情展示远端、本地与待移动目标的对应关系、指纹、最近确认时间、缺失计数和删除保护。`ACTIVE` 在列表中显示为「已登记」，本地实际状态通过展开详情另行检查。只有选定一个已启用任务才能操作，翻页保留最多 100 项选择，筛选变化清空选择；自动刷新不静默更新已选项的版本。

**Admin Bearer 接口：**

- `GET /api/v1/media-files?task_id=&status=&category=&q=&after=&limit=50`：`task_id`、`category` 为可选精确过滤；`status` 支持单值或逗号分隔的领域状态列表。`attention=true` 等价于筛选 CONFLICT_CREATE、CONFLICT_MOVE、WRITING、MOVING、DELETE_FROZEN；同时提供显式 `status` 时以它为准；`q` 最多 256 个字符，不含控制字符，大小写不敏感地匹配远端、本地和待移动相对路径，或字面匹配网盘文件 ID，`%`/`_` 不是通配符。按 `id ASC` 返回 `{items, next}`，`after` 为排他 UUID 游标，`limit` 为 1–200（面板每页 20）。无磁盘或网盘请求，无全表计数。迁移 `0008_managed_files.sql` 增加 `(task_id, id)` 索引。
- `GET /api/v1/media-files/{id}`：返回 `{file, task: {id, name, remote_root_path, local_root}, local: {state, checked_at}}`。文件输出含 `id/task_id/file_id/category/status/remote_rel_path/local_rel_path/pending_target_path/size_bytes/sha1/remote_mtime/last_seen_at/row_version/missing_scans/delete_protected/can_retry/can_rebuild_strm`。外部 ID、文件字节数和行版本均为字符串，日期为 RFC 3339；不返回播放键、STRM 正文、下载地址或凭据。
- 本地检查以任务锁非阻塞取得快照，进程内最多 2 项检查，磁盘读取在 blocking worker 中进行。根目录与子目录使用既有 `dirfd`/`NOFOLLOW` 原语，STRM 最多读 4096 字节，元数据最多 50 MiB；不下载或修改文件。`local.state` 为 `MATCHES`、`MISSING`、`DIFFERENT`、`NOT_REGULAR`、`PRESENT_UNVERIFIED`（元数据没有 SHA1）、`UNTRACKED`（历史记录/未持盘）、`UNAVAILABLE` 或 `BUSY`。状态只代表检查时的快照，不保证稍后仍相同。
- `POST /api/v1/sync-tasks/{id}/repair`：请求 `{action: "RETRY" | "REBUILD_STRM", files: [{id: "媒体文件 UUID", row_version: "正整数字符串"}]}`。必须显式选择 1–100 个互异文件，不能提交任意路径；空/重复/越界选择返回 400。持任务锁核对归属、账号、当前版本和可修复状态；陈旧/跨任务/不合格选择或锁忙返回 409。任务须启用、账号须 ACTIVE、根目录须可打开。存在待恢复的暂停运行时拒绝新修复，须先恢复或停止它。普通 `/run` 不能请求 `FILE_REPAIR`。
- 受理时先持久化 `FILE_REPAIR` 运行及选择断点，再交给后台执行，返回 `202 {status: "started", task_id, run_id, mode: "FILE_REPAIR", selected}`。复用单条运行详情、进度采样、停止接口与完成后去抖刷库。

**修复边界：**

1. `RETRY` 重新核对所选文件的实时远端事实，复用写前意向、粘性命名、非覆盖移动、强指纹纳管和元数据下载；支持创建/移动冲突在占位解除后恢复，以及 WRITING/MOVING 残留。`DELETED` 和 `DELETE_FROZEN` 不允许修复，后者仍走删除审批。
2. `REBUILD_STRM` 仅接受 ACTIVE 视频，远端路径和播放键须仍与记录相符；只在登记的本地路径缺失时补建，父目录缺失可安全重建。已有匹配文件零覆写保留 mtime，外来内容或特殊文件跳过。实际落位仍使用内核 `NOREPLACE`，检查后新出现的占位文件也不会被覆盖。
3. 对已有本地内容，重试先按原登记指纹核验；元数据缺少 SHA1 时，无法确认归属的现有文件不做替换。内容更新前再次核验；不提供「强制覆盖」或「删除占位文件」。创建冲突的目标仅在强指纹匹配时可安全纳管。管理员自行核对并移开占位文件后重新选择重试。
4. 按记录的远端父目录分组，从任务根逐级定位，并在文件列举前后核验实时祖先链。只暂存所选 `file_id`，校验返回条目的 parent ID 和路径组件；每目录最多 100 页、每轮最多 1000 页，深度受 `max_depth` 限制。父目录改名/移走、文件移到其他目录或移出任务根时，明确跳过并提示全量同步，不跨根搜索或猜测身份。同一父目录内的文件改名可由 RETRY 正常处理。
5. 网盘调用沿用 P1 配额、超时、鉴权刷新、重试和冷却，不在数据库事务内进行 HTTP。429 将操作与精确选择保存在断点；恢复沿用原运行 ID，先原子清除旧暂存，再重新核验远端事实。崩溃后已被先前文件操作改变版本的选择会按陈旧项跳过，避免旧请求重复施加；未完成的意向可刷新后重新选择，或由正常同步恢复。
6. `FILE_REPAIR` 永不推进缺失计数、删除预算或增量水印，不收敛未选中意向、不采纳其他文件身份、不清理目录快照。版本/远端/本地检查跳过计入 `repair_skipped`，原因写入 `REPAIR_STALE/REPAIR_REMOTE_MISSING/REPAIR_REMOTE_CHANGED/REPAIR_LOCAL_OCCUPIED/REPAIR_NOT_MISSING` 等有界进度项；创建、下载、移动冲突继续使用已有计数。`COMPLETED` 表示本轮处理结束，须结合跳过与失败计数判断每个文件结果。

首次元数据下载改为先登记 WRITING 意向，下载失败时保留可选择记录（本地可能尚无文件），便于定点重试；视频未达到白名单/样片阈值或没有播放键的条目仍跳过。已有记录的内容变更下载失败，仍保留旧远端事实以便下次重试。

验证覆盖真实 PostgreSQL 与临时目录上的缺失补建、外来内容保护、符号链接、跨根与陈旧选择、创建/移动冲突、首次元数据下载失败、冷却重核验、停止、版本字符串、分页筛选和移动端页面交互。部署需重建包含本轮源码及 `web/dist` 的镜像，启动自动执行迁移 0008；原 `v0.3.0` 标签不变。

### 7.9 事件授权与队列管理（封板后补充，2026-12-03）

2026-12-04 补充：账号页默认提供[一次扫码双凭据授权](../open115-single-scan-auth.md#5-已落地的会话接口与落库契约)。独立更新 Cookie 入口保留，并在 HTTP 校验后通过实际 UID、OAuth token_version 和事件 generation 守卫拒绝并发旧结果。Cookie 失效仅停用事件能力，不触发 OAuth 自动重授。

P1 增加事件父目录解析与批量重试/移除、独立的新视频自动定向预热，接口及持久化边界见 [日常使用增强](../operations-p1.md)。

- 账号页“扫码授权事件同步”：`POST /api/v1/accounts/{id}/events/qr` 返回不超过 240 秒的二维码会话；`POST /api/v1/accounts/{id}/events/qr/{session}` 只读内存状态，不等待上游长轮询。扫码开始时预留容量（进程最多 32 个），替换同账号旧会话并取消其后台工作；受控后台任务推进 pending → scanned → confirmed → authorized / expired / failed，240 秒截止或停机时退出。轮询返回 `{status, error}`，`error` 为安全中文原因或 null；失败时保留账号不匹配、授权失效、接口限流等已知原因，未知内部错误使用固定兜底文案，不返回数据库、上游原文或凭据。前端展示失败原因并停止该会话轮询，重新生成时清除旧错误。新登录必须与当前 OpenAPI user_id 匹配，保留 UID/CID/SEID/KID，Cookie 不返回给浏览器。
- `PUT /api/v1/accounts/{id}/events` 接受 `{"cookie":"…"}` 供受保护的管理客户端配置；在 AccountEvents 锁外完成 OpenAPI 身份与 Cookie 接口探测、密文封装，再 try-lock、二次校验账号有效并写入；管理保存/启停锁争用返回 409，成功或失败均显式解锁。`GET` 仅返回 configured/enabled、采集时间、issue_code、coverage_gap 与待处理/待核对计数。`PATCH {"enabled":false}` 暂停，重新启用仍受账号状态与冷却约束。离线超过观察窗口的 coverage_gap 提示持续保留，手动核对后可带 `acknowledge_gap:true` 确认清除。
- `GET /api/v1/sync-tasks/{id}/events` 最多返回最近 100 项待处理/待核对记录；`POST .../events/{job}` 重新核对；`DELETE .../events/{job}` 仅清除已停止的提示，不改本地文件。列表提供文件/父目录 ID 和最近运行 ID。
- 账号事件状态与任务事件列表均返回 `metrics`：`pending`、`needs_review`（十进制字符串）、`oldest_pending_at`（RFC 3339 或 null），累计 `batches`、`directory_requests`、`merged_reconciliations`（均为十进制字符串），以及 `quiet_seconds=15`、`max_wait_seconds=120`、`batch_max_hints=64`。账号与任务页局部轮询更新积压和累计计数，最长等待另以 15 秒本地 ticker 更新。统计范围为该账号/任务持久化的 EVENT 累计计数（迁移 0013 起独立于历史保留）；目录请求统计实际 `list_dir` 尝试（含失败与重试，不含祖先链、平铺增量、采集、当前位置查询、下载）。合并数是完整列举成功的批次省去的重复目录核对数，不是节省的 HTTP 页数；截断批次不记合并收益。运行详情增加 `directory_requests`、`event_hints`、`event_merged`；观测沿用采样持久化，崩溃可能丢失最后一秒附近的请求计数。
- 账号级 AccountEvents 锁隔离采集、授权轮换与启停；任务执行仍持 SyncTask 锁。事件请求进入 P1 列举配额，真实 429 持久化同步冷却，Cookie 失效只停用事件源，不覆盖 OAuth 凭据。普通接口失败等待 5 分钟，成功采集间隔 60 秒。离线期间可能遗漏历史，恢复后也不自动全量。
- 手动目录扫描的 `scope_path` 在运行结束后仍保留并展示；首次旧库入库需明确选择目录。暂停 FULL 必须手动继续，旧版无范围断点需先停止。

### 7.10 NAS 管理 CLI（封板后补充，2026-12-04）

`vane admin` 是现有 Admin REST 的薄客户端，支持任务启停/手动同步、运行查询/取消/等待、预热入队及账号/实例/节点/播放统计查询。地址按 `--url > VANE_ADMIN_URL > http://127.0.0.1:19799/`；只从环境读取 `VANE_ADMIN_TOKEN`，不加载服务端配置、数据库、主密钥或 115 App ID。输出单个 JSON 并保留字符串 ID/大整数，错误只打印固定信息和已知码；禁止重定向与自动重试写请求。FULL 必须显式选择目录，202 表示受理，等待仅 `COMPLETED` 返回 0，超时不取消运行。命令、退出码、边界和 NAS 示例见 [管理 CLI](../admin-cli.md)。

## 8. 演进里程碑与 Phase 1 验收清单

### 8.1 Phase 1 最小实现 vs Phase 2 增强实现边界

| 能力域 | Phase 1（当前核心闭环） | Phase 2（治理与多端增强） | Phase 3 / 后续路线（已封板项见下） |
| --- | --- | --- | --- |
| 网盘驱动 | `open115` OAuth2+PKCE、列举、UA 取链、原子刷新、确定性错误码 | 驱动健康度指标与告警增强 | 123 / 阿里云盘 / OpenList 兜底驱动（后续，未含于 0.3.0） |
| 限流与熔断 | 每账号 `list_qps` + `downurl_qps` 双 QPS 桶 + `429` 冷却暂停与断点保留 | 三通道配额（`P0`/`P1`/`P2` + 转码 `Lavf` 提权）+ 双域 AIMD 熔断 | 单 core 统一配额 + 多 proxy；多 core 分布式协调后续 |
| 同步引擎 | 有界 BFS 全量扫描 + 断点续扫、四重删除门控、非覆盖移动、原子落盘 | 平铺倒序增量同步 + Webhook 定点入库 | 夜间低速 MediaInfo 预热 |
| 媒体服务器 | 多 Emby 4.8.x / 4.9.x（实测 4.9.5）+ Jellyfin 10.9+/10.10+ 标准端点 302 反代与双层鉴权 | Jellyfin 10.10+/后续新版方言细化与按库刷新完善 | `vane proxy` 独立 Sidecar 子命令 |
| 可观测与运维 | `tracing` 结构化日志 + `/healthz` + `:19799` Admin API 引导闭环 | Prometheus `/metrics` + 轻量管理 Web UI（SPA 嵌入） | 多节点可观测聚合 |

MediaInfo 预热已于 2026-12-02 完成隔离测试库和真实 115 的[协议验证及按任务定时实现](../mediainfo-prewarm.md)：Emby 4.9.5.0 与 Jellyfin 10.10.7 可经 `PlaybackInfo` 补齐并保存音视频轨，未启用 NFO Saver 时保留已有 NFO；2026-12-03 补验确认 HDR10 两端保存（Emby 不提供 VideoRangeType），开启 NFO Saver 后两端会改写 NFO；普通单条刷新未触发探测，Jellyfin 重复预热仍会读取源站。同实例补验同时覆盖真实同步、自动刷库、P0 让步和崩溃恢复。该项包含于 0.3.0 Phase 3 封板，不变更 Phase 2 标签。Phase 3 同时封板告警、在线备份与管理台增强、HTTPS WS、resolver 严格隔离、单 core + 多 proxy 和节点观测，见 [验收记录](../history/acceptance/acceptance-phase3.md)。其他驱动与多 core 配额协调仍是后续路线。

### 8.2 Phase 1 验收清单（Acceptance Checklist）

完成 Phase 1 交付前，须逐项通过以下端到端验收场景（T3.3 实测记录见 [acceptance-phase1.md](../history/acceptance/acceptance-phase1.md)）：

1. **首次授权与引导**：通过 `:19799` Admin API 完成 115 OAuth 2.0 + PKCE 设备扫码授权（仅 `poll` 成功后入库）、创建 `media_server` / `sync_task` 并绑定作用域；凭据按带版本与 `kdf_mode` 头的 XChaCha20-Poly1305 信封 + 行级 AAD 加密写入 PG 18，日志全程零泄露 Token/API Key。
2. **扫描入库与路径安全**：执行有界 BFS 全量扫描，按白名单生成规范 `.strm`（纯 ASCII 无 BOM 无尾换行）并增量下载元数据；验证 `local_root` 禁重叠、Windows 保留名/截断、同名多版本粘性命名不覆盖、符号链接越界拦截、移动冲突暂停保护，以及同目录下未登记本地文件零误删。
3. **播放双层鉴权与跨账号防歧义**：多实例隔离下，无令牌、失效令牌或无该媒体库权限的用户请求 `/Videos/{id}/stream` 或 `/Items/{id}/Download` 均被拒绝（严禁命中缓存或借用管理员 API Key 绕过）；跨媒体服务器未授权 `task_id` 返回 `404`；跨账号 `play_key` 碰撞无法唯一消歧时拒绝取链并告警；遵循 `Host 精确匹配 → 同端口兜底 → 默认拒绝` 路由优先级。
4. **单跳 302 与取消安全**：合法客户端 Direct Play 命中托管 `.strm` 返回单跳 `302 Location: <115_cdn_url>`（NAS 零视频流量、UA 透传与动态 TTL）；并发 Range 请求、首请求中途取消及临界区二次查缓存交错竞态下，上游取链仅触发 1 次并成功写入缓存；远端移动后 `.strm` 零覆写。
5. **转码回源**：HLS `.m3u8`/`.ts`/`.m4s`/`.mpd` 与渐进式转码透明回源不返 302；媒体服务器 `ffmpeg` 访问 `:19798/p/...` 可正常获取直链完成转码播放。
6. **异常扫描禁止删除、断点续扫与审批安全**：模拟 115 目录接口报错、鉴权失效或 `429` 频控时，同步立即暂停/中止且物理删除数为 0；在提交断点事务前/后分别注入崩溃后重启续扫，已扫页不丢失且同一 `run_seq` 不重复累加 `missing_scans`；超预算待删自动冻结写入 `pending_deletes`，文件重现自动撤销，驳回后 `delete_protected` 免重复骚扰，审批执行前基于单调 `run_seq` + `row_version` + 远端缺失复核重校验；已有记录任务禁止 `PATCH` 变更 `local_root`/`account_id`/`remote_root_id`。
7. **重启、写前意向与清库重扫恢复**：模拟 `WRITING`/`MOVING` 写盘中断、持锁任务取消、服务强杀重启或清空数据库/删建任务后重扫：不遗留 PG Advisory Lock、启动自动将残留 `RUNNING` 归档为 `PAUSED_COOLDOWN`（有断点）或 `ABORTED_ERROR`、重启后正常解密已有凭据（切换 `kdf_mode` 快速报错），再次扫描顺带清理残留 `.vane.tmp.*`，已有规范 `.strm` 与 `(size, sha1)` 一致的元数据直接安全纳管且零覆写（`mtime` 不变），同名不同内容的未登记文件（如 Emby 自写 NFO/图片）严格保持 `CONFLICT_CREATE` 绝不覆盖。

### 8.3 核心必测边界矩阵

涉及以下子系统或契约的改动，均须补充对应的单元测试或 `#[ignore]` PostgreSQL 18 集成测试：

- **`open115` 协议与 Token 轮换**：使用 `wiremock` 离线确定性测试三步设备码流程（含长轮询状态 1/2/-1/0 与 `qrcode` 内容渲染、`40140118` 第三步才暴露）、并发刷新、`token_version` 双检与乐观锁、`40140117` 「先重读 DB 再冷却」规则、应用级错误码不置 `REAUTH_REQUIRED`、确定性错误码状态机（`40140125`/`40140126`/`40140116`/`40140137`/`429`）及 DB 提交瞬断重试；列举响应的字符串数值与 `fc/aid/fta` 过滤、固定排序分页；`t` 参数解析与 UA 不匹配 403 不缓存。
- **播放鉴权、缓存 Key 与跨账号防歧义**：以 mock Emby / mock Jellyfin 验证层 2 按方言选择的鉴权端点（Emby `Items?Ids=` 的 `TotalRecordCount` 0/1；Jellyfin 单条 `Items/{id}` 的 2xx/404）判定（无权拒绝、有权放行且同次调用取回 `Path`/`MediaSources`）、无令牌直接 401 不触上游、**严禁**使用 `/Users/{uid}/Items/{id}`、`PlaybackInfo`、stream/m3u8 作为鉴权依据、无令牌/失效令牌拒绝、`PlaybackInfo` 映射缓存 Key 含 `media_server_id`、`/p/` 路径切割与正则校验、跨账号 `play_key` 碰撞 fail-closed 拒绝。
- **取消安全 Singleflight**：首请求中途 Drop 取消不触发重复上游调用且成功写入 `moka`；临界区二次 `moka.get` 检查消除“初检 miss 挂起 → 前序写缓存清表 → 重复取链”交错竞态。
- **同步恢复与文件安全**：断点事务提交前/后分别崩溃恢复、同一 `run_seq` 下 `missing_scans` 幂等不重复累加、四重删除门控与非覆盖移动（`NOREPLACE` / `persist_noclobber`）、`WRITING`/`MOVING` 写前意向恢复与清库重扫强指纹安全纳管（含异内容 NFO/无 `sha1` 元数据拒绝纳管）、路径清洗/Windows 保留名/截断/同名多版本粘性碰撞、符号链接 `dirfd` + `O_NOFOLLOW` 越界防护。
- **数据库与锁安全**：`PgAdvisoryLockGuard` 取消/Panic/解锁失败时关闭底层连接（不脏归还连接池）、迁移脚本与部分索引受控 SQL 字面量（如 `'ACTIVE'`）与 `vane-core` 枚举一致性校验、已有记录任务禁止 `PATCH` 变更归属字段。
- **平铺倒序增量与定点入库（P2-1.3）**：wiremock 断言 `list_flat_recent` 固定 `custom_order=2&o=user_utime&asc=0&show_dir=0&cur=0&record_open_time=0`、`limit` 钳制 ≤ 1150（请求 5000 → 发出 1150）、从不发送 `user__utime`，`dir_ancestors` 单次 `cid=<pid>&limit=1` 请求读取 `path[]`（数字 `cid` 精确为字符串、无 `path[]` 为 `Protocol`）；`#[ignore]` PG 集成测试覆盖：早停水印（第一条低于阈值的条目后不再请求下一页、水印单调推进到本轮最新 `upt`、无水印仍为有界增量，绝不自动全量）、未知 `pid` 经 `path[]` O(1) 回填 `cloud_dirs` 且本轮同目录只查一次、祖先链不含任务根即跨根拒绝（零落盘、零快照）、增量页偏移断点 429 暂停/续扫且暂停不推进水印、`PATH_TRIGGER` 逐级定位只列目标子树、不存在目标 `ABORTED_ERROR`、定位途中 429 带 `target` 断点续扫、目录上限截断与路径治理；**增量/定点零推进 `missing_scans`、零删除、零 `pending_deletes`**，且不收敛孤儿意向、不采纳"已消失"身份。`vane-server` 侧：`/run` 的模式与显式目录校验、`trigger-path` 未配置 `404` / 错误密钥与 Admin Token `401` / 正确密钥 `202` / 入口限流 `429`（含"限流先于鉴权"）、相对路径须带 `task_id`、绝对路径取最长根任务且并列 `400`、锁忙 `409`、存在暂停运行时优先续扫；仅增量 Cron 热重载与清空剪枝，旧全量 Cron 不执行、`PAUSED_COOLDOWN` 优先于增量槽。


## 8.2 0.4 开发线：容量与匹配加固

2026-12-07 发布的 RC8 [收件箱规则整理](../inbox-organizer.md)包含 core 两条可编辑正则管道与 KEEP 状态机、db 规则/不可变预演/执行日志及持久控制审计（0019–0021）、drivers 单次 mkdir/单文件 move/小写 MP4 rename、server P1 扫描及执行工作器、控制台确认/进度/取消/显式恢复。写入开关 `VANE_ORGANIZER_WRITE_ENABLED` / `organizer_write_enabled` 默认 false，配额等待后再核对；HTTP 受理前取规则→全局根会话锁并交给工作器，每步 checkpoint 后才派发，未知结果不重试。OFFLINE 日志不提升为 OPEN115，重启不自动恢复云端写入；审计查询与取消在开关关闭时可用。0022 新增最终 COMPLETED CAS 同事务捕获规则和同步请求，以及固定 run ID / 目录 ID 的通用 PATH_TRIGGER 入口；原目标 ID 或路径变化时中止，不采用同路径替代目录。后台交接派发与控制台同步状态已接通：请求→全局根→任务锁，首次受理复核完整归档事实；PENDING 和尚未终结的 ACCEPTED 均可恢复原固定 run ID。普通同步不得隐式续跑这些请求，等待/人工核对保留原关联与审计。两份指定样本的真实 KEEP、固定 PATH_TRIGGER、精确恢复及备份还原验收通过，具备小写 `.mp4` + KEEP 的受控上线条件，见[验收记录](../history/acceptance/inbox-organizer-acceptance.md)。RC8 本机部署及迁移已完成，正式写入窗口仍关闭；后续升级与写入按[部署方案](../inbox-organizer-deployment.md)执行。

2026-12-07 后续本地增量扩展 KEEP 为预演配置识别的所有视频格式、已绑定字幕及多视频目录，新增执行日志 version 2，保留 version 1 命令与恢复语义，迁移仍为 0022。核心逐个文件核验与恢复；Admin API 增加逐项 `execution_block_reasons`，控制台区分预演就绪和满足执行条件。扩展尚未发布/部署；真实协议证据仍限历史小写 MP4，见[格式扩展验收](../inbox-organizer-formats.md)。生产保持 RC8 和写开关关闭。

当前版本字段为 `0.4.0-rc.8`，该扩展是 RC8 发布后的本地增量，不改写已发布 RC8 或已封板 `v0.3.0` 的身份。`vane version` 输出语义版本和构建 revision；all/core 的 `/healthz` 与总览 health 增加 `revision`，管理 `/metrics` 提供 `vane_build_info`。本地构建自动读取 Git，工作区有改动时带 `-dirty`；无 Git 的镜像通过 `VANE_BUILD_REVISION` build arg 注入，否则明确显示 `unknown`。升级与数据库兼容顺序见 [升级说明](../upgrade-0.4.md)。

会话锁统一经组合根共享的 `PgLockManager`：查询 10、后台锁 4、刷新锁 2 个连接上限；后台饱和时普通查询和刷新仍有独立资源。调度的阻塞调用在信号量上等待；手动 try-lock 容量满返回 `409 task_busy`，尚未创建运行记录。事件采集内的任务准入使用 try-lock，容量不足保留提示待下轮处理。`vane_db_pool_connections` / `vane_db_pool_idle` 按 query/background/refresh 分池，`vane_lock_limit`、`vane_lock_admitted`、`vane_lock_waiting`、`vane_lock_busy_total` 和 `vane_lock_wait_seconds_sum/count` 按 background/refresh 观测准入；wait 统计包含取消等待，不代表所有 SQL 的延迟。

物化阶段一次建立 `file_id`、缺失项 `play_key`、缺失项 `(sha1,size)` 哈希索引，匹配开销由逐项线性扫描变为平均 O(N+M)。歧义键整轮保持歧义，play key 不唯一时仍可尝试唯一指纹；过滤、目录作用域与再次读取数据库防止重复纳管的校验保持。部分扫描通过 staging EXISTS 只读取本轮 ID 的完整实体，另取全任务本地路径保留命名防冲突。FULL 仍需完整事实集合；staging、FULL 实体和本地路径仍有线性内存开销，未声称已实现全流程流式分页。实测记录见 [加固验证](../history/validation/validation-0.4.md)。

## 9. Phase 3：core 与无状态 proxy（2026-12-03）

`vane [all]` 保持单进程默认部署。`vane core` 启动数据库、Admin API、同步调度、预热、告警与唯一 DirectLinkResolver/QuotaGovernor/Singleflight/CDN 缓存，默认仍提供内部 resolver；不绑定主代理或媒体服务器额外端口。`vane proxy` 只连接 core，持有脱敏路由策略、客户端鉴权/路径缓存及活跃播放窗口；不加载数据库、主密钥、115 App ID、网盘令牌或媒体服务器管理员 API Key。`MediaServerRoute` 已移除管理员密钥，后台通知仍从 core 的领域配置单独读取。

### 9.1 启动与配置

| TOML 键 | 环境变量 / CLI | 默认与要求 |
| --- | --- | --- |
| `sidecar_token` | `VANE_SIDECAR_TOKEN` / `--sidecar-token` | all/core 可选，缺省关闭内部端点；proxy 必填；必须与 Admin Token 不同 |
| `core_url` | `VANE_CORE_URL` / `--core-url` | proxy 必填；HTTP(S) 基址，无 userinfo/query/fragment 或末尾斜杠 |
| `sidecar_poll_secs` | `VANE_SIDECAR_POLL_SECS` / `--sidecar-poll-secs` | proxy 默认 5，范围 1–60 秒 |
| `proxy_listen` | `VANE_PROXY_LISTEN` / `--proxy-listen` | all/proxy 默认 `0.0.0.0:8097`；core 不绑定 |
| `resolver_enabled` | `VANE_RESOLVER_ENABLED` / `--resolver-enabled` | all/core 默认 true；proxy 默认 false，显式 resolver_listen 则默认启用 |
| `resolver_listen` | `VANE_RESOLVER_LISTEN` / `--resolver-listen` | 启用时默认 `127.0.0.1:19798`；遵守 shared/strict 策略 |

配置优先级仍为 CLI > env > TOML > defaults。proxy 使用独立的最小 bootstrap 类型，无需填充虚假控制面凭据。首份快照成功且领域校验通过后才绑定播放监听器并进入就绪；失败直接退出。后续轮询失败保留最后有效快照。`SIGHUP` 重读配置并刷新快照；core 同样热轮换独立令牌。基本监听地址变更需要重启对应进程；媒体服务器 `listen_port` 在 all/proxy 中随有效路由表动态启停，绑定失败每 5 秒重试并记录固定提示，不能把路由更新当成端口已绑定。Docker 映射仍由部署系统管理。SIGTERM/SIGINT 停止轮询及上报，再以 5 秒宽限期排空监听器。历史保留、事件累计计数与播放分流观测见 [P2 运维](../operations-p2.md)，上游回调见 [标准接入模板](../ecosystem-triggers.md)。

### 9.2 内部协议（core Admin listener）

三端点仅接受独立 Sidecar Bearer；未配置令牌时均为 404，错令牌、Admin Token 或重复 Authorization 头为 401。控制面 SPA fallback 不接管 `/internal/` 路径。通信使用 reqwest/rustls，禁重定向、连接超时 5 秒、请求超时 30 秒；JSON 响应上限 2 MiB，上行正文上限 128 KiB，错误正文不进入日志。

- `GET /internal/v1/proxy/snapshot`：version=2、单调 `config_revision`、servers、顶层共享 task_roots 与 policy。core 在一个只读 `REPEATABLE READ` 事务中读取修订号、实例、绑定和任务根，避免拼出跨版本授权快照；路由含 id/kind/upstream/route_host/listen_port/resolver_host/resolver_allow_cidrs/allowed_tasks/path_prefix_map，policy 含 internal_bases/trusted_proxy_hops/head_passthrough/resolver_isolation_mode。全部任务根仅以顶层 `[task_id, local_root]` 元组数组传送一次，接收端校验一次后各路由共享同一 Arc；实例仍只拥有各自 allowed_tasks，全任务根继续用于消歧。捕获仅去重相同元组，同 ID 不同根、重复 ID、授权任务缺根均拒绝，不静默覆盖。`path_prefix_map` 用 `[container, host]` 元组数组。
  - 确定性排序后计算内容 ETag，支持 If-None-Match → 304；无任何凭据。proxy 还原时逐项调用 URL、Host、CIDR、路径和枚举构造器，拒绝重复或无效路由身份、未知版本/字段与越界集合。策略和表以同一 ArcSwap 原子替换，拒绝低修订覆盖高修订并清理缓存。core 管理写入提交后重建失败会返回“已保存、待应用”并由后台重试；并发重建按修订单调发布。
  - 两端共同限制序列化 UTF-8 JSON 为 **2 MiB**（含转义字节，等于上限可用）；最多 256 个实例、共享根最多 10000 个，每实例授权任务最多 10000 个。发送端有界序列化，超限返回 `503 snapshot_too_large`，不生成 ETag、不返回 304、不刷新该节点的快照在线记录；接收端拒绝超限 200，保留旧状态且不续健康。40 实例×1000 根、每实例授权一个任务的实际 HTTP 回归通过（含长路径、中文、引号和反斜杠，正文小于 300000 字节）；集合上限不是对任意长度路径或密集绑定组合都能分发的承诺。超限须缩减配置后重试，不截断根、不放宽消歧或接收上限。
- **快照应用确认**：首次 bootstrap 在公开服务状态、保存 ETag 和标记健康前，将 cfg、路由表与实际 config_revision 一起初始化，不使用默认 0 代替远端版本。单个 proxy 的条件轮询从读取 ETag 到安装和确认串行执行。只有快照安装成功才更新 ETag、健康时间及成功指标；低修订被拒绝时保留已应用快照与其 ETag，计同步失败，不续健康租期，也不清理使用计数。304 必须来自携带已应用 ETag 的条件请求，若响应另带 ETag 则必须与请求一致。core 恢复到较低数据库修订后，旧 proxy 会持续拒绝并在 90 秒阈值后不健康；须按恢复流程协调重启 proxy 重新 bootstrap，不能关闭修订单调检查。
- `POST /internal/v1/proxy/resolve`：version=2，media_server_id/driver/play_key/allowed_tasks/user_agent/client_ip/class。class 只允许既有 `P0_PLAYBACK`、`P2_BACKGROUND`；播放键仍为字符串，UA 原字节转发。成功返回 location/expires_at；错误 `{error:{code}}` 固定映射为 404 not_found（含跨账号歧义）、503 rate_limited、502 upstream。禁止序列化后端错误详情或歧义账号。所有 proxy 共享 core 的唯一 governor、取消安全 singleflight 与 CDN 缓存，无 Redis。
- `POST /internal/v1/proxy/playback-active`：`{keys:[{play_key,age_ms}]}`，单批最多 256。proxy 本地立即标记，经最多 1024 个键的有界去重队列每秒异步批报；上报失败只告警、保留有界未过期观测，绝不等待网络后再播放。core 按观测年龄扣除队列等待时间，较旧的还原时间不覆盖较新的时间，避免重试重复放大活跃窗口；跨节点网络传输时间仍存在少量偏差。每次真实播放观测才入队，不能定时重报整份活跃窗口。跨节点上报生效后，媒体服务器 ffmpeg 访问 core `/p/` 获得同样的 P0/Lavf 提权；首次上报前存在至多一轮上报间隔的窗口，失败时仍按正常 P2 规则处理。

取链正文协议升级为 **version=2**，新增 `media_server_id`。`:8097` 和 strict `/p/` 必须传可信路由选中的实例 ID 与非空任务集；core 以数据库当前启用状态和绑定重新校验，旧快照不能扩大授权。shared `/p/` 显式传双 null；core 当前策略为 strict 时拒绝旧 proxy 的 shared 请求，且响应前再查策略。独立 Sidecar Token 表示受信代理身份，不向媒体客户端开放，也不把它解释为单实例租户凭据。

core 每次取链先校验当前授权，返回前再校验，缓存命中和在途 singleflight 均适用。解绑/停用/删除提交后，最后一次授权查询看到新状态即返回 404；快照拉取故障、保存成功但路由重建失败不延长此授权。最后一次查询与发送响应之间仍有并发窗口，已发出的 CDN URL 只能等待服务商自然失效。共享模式保持明确的内网无实例隔离语义，strict 不降级 shared。

协议兼容矩阵：新 core＋新 proxy 的快照和 resolve 正文均使用 version=2，URL 仍保持 `/internal/v1/proxy/...`；两种正文分别校验版本。旧 snapshot 的每实例 task_roots 与新顶层字段互不兼容，新节点不回退旧快照。旧 proxy 缺少 resolve 版本或实例声明时新 core 拒绝；新 proxy 的新增字段被旧 core 拒绝，且不重试旧正文。此变更须 core/proxy 成组升级或先摘流升级，混用期间快照/取链失败；回退前先确认配置按旧格式重复任务根后仍能在 2 MiB 内分发，再成组回退并重新装载授权，不提供降级绕过。

### 9.3 验证

离线环回测试组合 core HTTP 端点、两个媒体方言、mock 115 驱动和远端 resolver，覆盖权限拒绝、单跳 302、转码回源、两条 WebSocket 路径及真实双向帧、ETag/304 与实体变化后快照更新、缺失/错误/控制面令牌、快照零凭据、结构化错误脱敏和核心不可达 502。实际 proxy 子进程在清空环境、显式空 TOML 下启动，跨进程上报后 core `/p/` 的 Lavf 请求使用 P0，并通过 SIGHUP 与优雅 SIGTERM；边缘无数据库连接。队列边界和旧观测不覆盖新观测有确定性单元覆盖。所有默认 Mock 不访问真实网盘或生产实例。


### 9.4 多节点观测与在线状态

`node_id` / `VANE_NODE_ID` / `--node-id` 严格接受 `^[A-Za-z0-9._-]{1,64}$`，非法输入启动或 SIGHUP 拒绝。默认按角色稳定生成 `vane-all`、`vane-core`、`vane-proxy`；部署多个 proxy 时为各节点设置不同 ID。core 的 SIGHUP 保留启动角色，不能把 core 指标误改为 all。

| TOML 键 | 环境变量 / CLI | proxy 默认与边界 |
| --- | --- | --- |
| `metrics_listen` | `VANE_METRICS_LISTEN` / `--metrics-listen` | `127.0.0.1:19800`，提供 GET /healthz 与 /metrics |
| `metrics_enabled` | `VANE_METRICS_ENABLED` / `--metrics-enabled` | true；false 关闭运维监听器 |
| `metrics_token` | `VANE_METRICS_TOKEN` / `--metrics-token` | 可选独立 Bearer；省略可使用显式提供的 admin_token，绝不复用 sidecar_token |
| `metrics_unauthenticated` | `VANE_METRICS_UNAUTHENTICATED` / `--metrics-unauthenticated` | false；无上述鉴权令牌时 /metrics 为 401，/healthz 始终可探测 |

运维监听器先于首份快照启动：/healthz 在尚未获得有效快照时为 503，成功校验后为 200；距离最近一次有效 200 或 304 达到 90 秒时为 503。无效/失败响应不刷新健康时间。后台仍保留最后有效路由，陈旧快照的健康状态可供调度系统摘流。配置的 metrics/node_id/令牌可以 SIGHUP 重读；监听地址变更需要重启。metrics_token 与 sidecar_token 相同会被配置校验拒绝；免鉴权仅在受控网络按需显式启用。

Prometheus 0.0.4 导出包括 `vane_node_info{node_id,role} 1`（三角色均有）、现有 vane_playback_responses_total/vane_playback_routes_total、proxy 的 vane_proxy_snapshot_age_seconds（初始无快照为 NaN）、vane_proxy_snapshot_sync_total{outcome="ok|not_modified|error"} 及 vane_proxy_core_resolve_duration_seconds{outcome="ok|not_found|rate_limited|error"} 直方图。同步计数覆盖首份快照和后续轮询，取链计时覆盖完整 core HTTP 往返及错误。其余标签均是固定枚举，不含路径、IP、播放键、网盘文件 ID 或任何凭据。

每次快照拉取携带 `X-Vane-Node-Id`。core 仅在独立令牌鉴权成功、节点 ID 合法并生成快照 ETag 后记录心跳（200/304 均更新）。缺失头兼容旧调用、不登记；重复或非法头为 400。运行态表最多 1024 项，满时淘汰最早心跳；按单调时间 90 秒 TTL 清理，无数据库表。Admin 鉴权保护的 `GET /api/v1/nodes` 返回活跃节点数组，每项只有 node_id、RFC3339 last_seen_at、snapshot_etag；core /metrics 同时导出 vane_connected_proxy_nodes。节点清理在查询、心跳及采集时自动进行，重启后重新登记。

验证覆盖标识字符/长度及配置优先级、三角色身份格式与标签脱敏、proxy 就绪前/成功后/陈旧时健康响应、独立指标令牌/免鉴权切换、真实 200/304 心跳登记、错误令牌不登记、TTL 精确到期和容量限制，以及真实数据库上的 Admin 节点查询鉴权。

### 9.5 容器角色与健康检查

仓库镜像默认 CMD=all，健康检查默认访问 `127.0.0.1:19799/healthz`，兼容既有 Compose。core 容器使用 `command: ["core"]`，仍检查 Admin listener。proxy 容器使用 `command: ["proxy"]` 并提供 VANE_CORE_URL/VANE_SIDECAR_TOKEN；健康检查须覆盖为 `["CMD", "vane", "healthcheck", "--url", "http://127.0.0.1:19800/healthz"]`。若修改 metrics_listen，健康 URL 同步修改；关闭运维监听器时自行提供外部健康策略。仅 core 挂载数据库及加密材料，proxy 不挂载数据目录、媒体目录或主密钥。core/proxy 通信和内部 resolver 仅暴露于受控网络；容器跨网络访问时将相应监听器显式改绑 0.0.0.0，宿主端口映射仍限制暴露面。额外 media_servers.listen_port 仅 all/proxy 绑定。
