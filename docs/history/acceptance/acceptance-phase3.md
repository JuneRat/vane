# Phase 3 / 0.3.0 验收记录

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

核对日期：2026-12-03（Asia/Shanghai）。本记录覆盖 `v0.2.0-phase2` 之后至 0.3.0 的已确认范围；原 Phase 1/2 标签保持。其他网盘驱动、多 core 配额协调及未确认扩展不含于本次封板。

## 范围与结果

| 验收项 | 环境与验证 |
| --- | --- |
| 配额与通知修复 | 可控时钟验证半开探针只在真正准入时领取，等待/取消不占用唯一探针；忙碌任务不推迟其他任务刷新，也不无限延长自己的去抖期限。 |
| 无人值守告警 | 离线 HTTP Mock 验证稳定载荷、瞬时失败重试与脱敏；PG 18 验证可并发领取、故障恢复、冷却和过期回执隔离，默认未配置接收器时关闭。 |
| 在线备份与隔离恢复 | 真实 Compose 演练自动密钥、环境高熵密钥和口令三模式。只读数据库快照与清单/归档一致，权限及 SHA-256 校验、凭据 AAD 解密、迁移与记录计数均核对；恢复不启动同步/预热工作器。新增预热与 resolver 隔离列逐列恢复。 |
| 管理台增强 | Playwright 验证运行详情保留合法零计数、尚未结束状态和缺失统计；任务内批量审批选择在新记录到达、混合结果与部分请求失败时保持准确。 |
| 按任务 MediaInfo 预热 | 默认关闭，UTC Cron、低速间隔、单轮上限、持久化游标/期限、配置代次 fencing、单项确认 GET、防重入和取消释放锁。PG/HTTP Mock 覆盖托管范围、完整跳过、P0 让步、上游错误退避及崩溃恢复。真实 115、双端自动发现与同实例联动沿用 2026-12-02 的 [实测记录](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/mediainfo-prewarm.md)，本轮不重复访问生产或真实网盘。 |
| HDR10 与 NFO Saver | 六个 Docker `--internal` 独立空库完成 SDR/HDR10/NFO Saver 对照。Jellyfin 10.10.7 保存 HDR + HDR10 类型；Emby 4.9.5.0 保存 HDR 10、未提供 VideoRangeType；两端保存颜色三字段及 10-bit 并在源站关闭后重启保留。两端开启 NFO Saver 后首次 PlaybackInfo 改写 NFO 并移除自定义注释；未启用保存器时 NFO 保持。STRM 和标题剧情全程保持。管理台提示及 SDR/两种 HDR 方言单测已同步。 |
| HTTPS WebSocket | 隔离环回 TLS、临时证书及私有测试根验证 `/socket`、`/embywebsocket` 的 101 与双向帧，非 101 流式状态透传，无效证书/断开脱敏 502；明文回归通过。生产使用 rustls/webpki 根，无 OpenSSL 或回退客户端。 |
| resolver 严格隔离 | shared 默认兼容；strict Host 优先并交叉核验 CIDR，未命中 Host 时唯一 CIDR 选择，重叠/空绑定/伪造来源 fail-closed。覆盖 IPv4、IPv6、mapped IPv6、可信转发跳数及热切换。PG 验证 0005 升级、Host 唯一性、受检还原和备份，Playwright 验证字段编辑与清空。STRM 路径格式不变。 |
| core / 无状态 proxy | 默认 all 保持；core 提供控制面与唯一 governor/取链缓存，proxy 不加载数据库、主密钥、115 或媒体管理员凭据。独立令牌、零凭据快照、ETag/304、领域校验及原子刷新、结构化错误、非阻塞活跃播放批报均有环回覆盖。两个边缘共用同一 core 的 singleflight；上游变化后旧授权缓存不再有效。 |
| 实际 proxy 子进程 | 清空环境并指定空 TOML，仅提供 core URL 与 Sidecar Token 启动。认证播放单跳 302；活跃上报后 core 的 Lavf 请求使用 P0。实际 SIGHUP 和 SIGTERM 通过，无数据库依赖。 |
| 多节点观测 | 三角色 node_info、受控 ID、独立/可选免鉴权指标、快照年龄及同步结果、core 取链往返直方图。健康状态在无快照/有效/90 秒陈旧时分别 503/200/503。授权 200/304 心跳登记，错误令牌不登记，1024 项容量与 90 秒 TTL 确定性覆盖；Admin 节点查询鉴权在 PG 18 上验证。 |

协议、配置、监听器变更边界见 [architecture.md §9](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#9-phase-3core-与无状态-proxy2026-12-03)；数据库继续为核心 10 表 + `task_prewarm`，节点状态只在内存，见 [database.md](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md)。

## 最终门禁

使用本机 Rust 1.98.1、PostgreSQL 18、Docker/OrbStack，以及锁文件固定的 TypeScript/ESLint/Vite/Playwright。HTTP 与驱动回归采用离线 Mock；真实数据库用例保持 `#[ignore]`，独立设置测试数据库与备份镜像运行。

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace` | 257 个默认测试通过，89 个真实库/恢复测试独立运行 |
| `cargo test -p vane-core --test workspace_dag` | 单独执行通过，六 Crate DAG 保持 |
| 最终镜像 `docker build -t vane:backup-test .` | 多阶段 Linux 构建通过，二进制实际报告 0.3.0 |
| PG 18 + 最终镜像 `cargo test --workspace -- --ignored` | 89 项通过，零失败；包含三种密钥模式的真实记录恢复演练 |
| `npm ci --ignore-scripts`、typecheck、lint、build、test | 全通过，4 个 Playwright 回归，web/dist 与容器内嵌 JS/CSS 字节一致 |
| 容器版本、all/core/proxy 角色与健康检查 | 新空库 + Docker internal 网络：三角色均 healthy；core 不监听 8097，proxy 无密钥文件；指标角色、节点登记、独立鉴权与 SIGTERM 零退出码均通过 |
| 文档链接、11 表与配置键一致性 | 31 个本地链接/锚点通过，0001–0005 共 11 表，新配置键与 ConfigLayer 一致 |

本轮备份与容器门禁使用同一最终镜像 `vane:backup-test`，镜像 ID 为 `sha256:3884da6b9a3f5822580171ec780f62075b3cce74213a0ba13896133d57cb9700`。

## 封板边界

2026-12-04 后续 P2 已补充独立端口热启停，解除下文记录的端口重启限制；原 0.3.0 验收结论与标签不变。新配置和回归边界见 [P2 运维](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/operations-p2.md#独立监听端口热生效)。

Sidecar 仅支持单 core + 多 proxy，core 故障时远端取链返回 502；轮询保留最后有效路由，超过健康陈旧阈值由运维系统摘流。新增或修改媒体服务器端口需要重启代理。跨节点 P0 在活跃批报成功后生效，首次上报前或上报失败时仍遵守 P2。需要 NFO 原字节保留时关闭媒体服务器保存器或将媒体目录只读挂载；Vane 请求不能承诺阻止上游保存器写盘。

所有实验与演练仅使用本任务临时资源，临时容器与网络已清理，生产/原验收实例保持。0.3.0 以本地标签 `v0.3.0` 标识封板提交，工作区干净，未推送远端。
