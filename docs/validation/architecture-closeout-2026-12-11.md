# 旧架构遗留说明收尾

日期：2026-12-11。接续[具名模块边界核查](module-boundaries-2026-12-10.md)，范围限 `sync::pipeline`、`sync::path_trigger`、`SyncEngine` 的现行归属与当前文档中的切换状态，不扩展为全仓审计。

## 实际遗留与处理

| 对象 | 确认的残留 | 本批处理 |
| --- | --- | --- |
| `pipeline` 模块说明 | 仍以旧八步流程和 Phase 2 描述生产入口，把 FULL 模式本身解释为清理资格 | 改为 library 请求的执行适配；明确领域策略、恢复资格、物化服务与共用清理门控，手动 FULL 只新增/更新 |
| `path_trigger` 模块说明 | 仍称旧共享密钥 `POST /api/v1/sync/trigger-path` 为调用入口 | 明确旧接口固定 410；生产固定 ID 请求先核对当前祖先事实，历史无固定 ID 检查点保留缓存/逐层定位适配 |
| `SyncEngine` 与相关注释 | 配置、配额及启动职责仍指向旧架构章节 | 明确执行适配、共享 cloud 配额与存储恢复；保留有效代码 |
| 当前状态与设计说明 | 部分概要沿用隔离候选批次的“真实实例未切换” | 明确该结论的原批次范围，当前本地实例已切换并开放；历史验证记录保留原版本和日期 |

当前生产调用仍由 `try_reserve_library_request` 使用 library 的策略和恢复判断，`materialize` 调用 library 应用服务；数据库、受管文件、检查点、任务锁和 jobs 容量仍为有效适配。`path_trigger` 同时供 scoped FULL/PATH_TRIGGER 执行使用，不能按旧名称删除。

未发现本范围内新增可删除的独立生产准入或无调用包装。此前已移除的旧路径/事件直跑入口保持退役；发行构建不启用历史 `test-hooks` 构造。真实运行、暂存、未决意向、媒体文件和整理记录不随注释收尾改写，依赖门禁不变。现行说明见[统一替换后的生产入口](../architecture.md#统一替换后的生产入口)。

## 验证

本批只修改 Rust 注释和文档，不改变业务逻辑、接口、配置或数据格式。独立 CLI 的 HTTP 204 修复见 `3c2f09c` 及[CLI 契约](../admin-cli.md#命令与输出)。

| 检查 | 最终结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过；使用 locked/offline 依赖 |
| `cargo test --workspace` | 709 项默认测试通过、465 项环境/数据库用例默认忽略；11 组 doc-tests 完成，0 项通过 |
| 文档与差异 | 本地链接、章节锚点和 `git diff --check` 通过 |

最终 Rust/Cargo 文件指纹在门禁前后相同；日志、命令结果和指纹保存在 gitignored、0700 的 `target/architecture-closeout-20261211/`。不以本批默认 ignore 用例代替新的隔离数据库回归；本批没有数据模型或运行逻辑变更。

实际本地实例的主链路验证另行记录，当前切换引用见[本地交付](local-image-switch-2026-12-11.md#后续配额快照降频)。本批不代表完整 R3、全部客户端或目标容量验收完成。
