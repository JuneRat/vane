# 现行模块边界核查

日期：2026-12-10。基于 `a268b64` 后的工作区，核查剩余 sync/server 适配与共享 core 的归属。本记录是具名调用链核查，不代替全仓分层审计或完整 R3 验收。

## 调用链与处理

| 核查对象 | 实际调用证据与归属 | 本批处理 |
| --- | --- | --- |
| `sync::pipeline::try_reserve_library_request` | library 的 `execution::Strategy` 决定模式，`recovery` 校验原请求运行身份；sync 取得 jobs 容量与任务锁、读取 PG 观察并保存检查点 | 保留适配；无新增独立业务准入 |
| `sync::materialize::run` | 构造受检 `MaterializationRun`，调用 library 的 `MaterializationService`；Adapter 实现存储、受管文件、元数据和观察端口 | 保留 NOFOLLOW/非覆盖文件效果与数据库意向，不复制领域编排 |
| `server::library::Executor` | 完成判定调用 library 的 `execution::completion`；启动调用 `dispatch::start_reserved`，派发调用同一领域 `dispatch` | 保留 HTTP/PG/锁/生命周期装配；错误和容量结果映射为领域 Issue |
| `server::library::rotate` | 读取持久轮转候选，按 library 的任务过滤规则复核，再经持久请求入口 enqueue；读取通过共享 upstream | 保留轮转装配，未建立独立配额/刷新或直跑入口 |
| `server::organizer_execution` | organizer 已拥有观察、执行布局、写执行和处置资格；server 适配会话锁、PG、共享 cloud 与交接 | 保留基础设施与进程装配，不能按旧文件名称删除 |
| `core` | 导出共享 ID、路径/URL、配置、密码与节点/会话、播放隔离及受检资源策略；entity 仅余 `InvariantError`/`UpstreamUrl`；无账号凭据、任务/文件实体或物化编排 | 将“domain core”改为共享原语说明，明确实体所有权 |
| 旧运行与文件操作 | 无生产方的旧路径/事件独立准入和路径直跑已删除；低层历史运行构造在 test-hooks；文件修复、删除批准仍有独立受管选择和当前事实复核 | 保留历史状态与未决意向的恢复证据；不把仍有效的操作误作重复入口 |

核查的上述生产链路未发现需要新迁移的重复业务规则或跨域资格判断。修正 workspace、core、sync 与 DAG 测试头部仍引用旧架构章节/八步引擎归属的说明；不改变生产行为或数据格式。

## 依赖门禁与文档角色

当前 11 个 workspace 成员的精确内部依赖由 `crates/vane-core/tests/workspace_dag.rs` 校验；本批未变更依赖边，不放宽门禁。library 依赖 cloud/core/jobs，organizer 依赖 cloud/core，media 依赖 core/library；db/sync/server 的基础设施依赖不能反向引入这些业务域。

现行职责见[架构概览](../architecture.md#代码职责与依赖)，目标与实施顺序见[重设计方案](../prototype-architecture-redesign.md#3-业务域与依赖边界)。旧六 Crate 图仍保留为历史结构记录，不作为当前依赖依据。真实运行、暂存、文件意向和整理日志按[数据映射](../history/prototype-delivery-2026-12-12.md#入口替换与数据映射)保留，实际部署未切换。

## 验证

Rust 注释与备份夹具修改提交前，完整 fmt、workspace/all-targets Clippy（`-D warnings`）、workspace tests 及无 test-hooks 的生产 lib/bin 检查全部通过。工作区为 684 成功 / 429 默认忽略、11 组 doc-tests；全部 Cargo 以 CARGO_BUILD_JOBS=2、locked/offline 串行执行，实际退出码均为 0。源码/夹具指纹 `7a0c09888f30c56ccf2cd47ceb32c2b64674e359eb35a0fee124abfb3cd85315`，结果 `/tmp/vane-boundaries-v5-gates-results.json`。v5 实际镜像/还原独立记录，不能沿用 v4 的镜像结果。
