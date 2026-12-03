# AGENTS.md — Vane 开发与协作规范

## 1. 项目边界与开发原则

- **定位**：自托管 NAS 网盘媒体入库与 302 直链播放系统（Direct Play 单跳直链，转码透明回源）。
- **Non-Goals**：不做 TMDB 刮削/洗版重命名器、FUSE/WebDAV 挂载、视频流中转/转码、Plex 支持。
- **阶段纪律**：Phase 1 已封板（本地 tag `v0.1.0-phase1`，见 [验收记录](docs/acceptance-phase1.md)）。**Phase 2 已于 2026-12-02 封板**（本地 tag `v0.2.0-phase2`，见 [验收记录](docs/acceptance-phase2.md) 和 [阶段范围](docs/architecture.md#81-phase-1-最小实现-vs-phase-2-增强实现边界)）。**Phase 3 / 0.3.0 已于 2026-12-03 封板**（本地 tag `v0.3.0`，见 [验收记录](docs/acceptance-phase3.md)）；范围为告警、备份、管理台与预热增强、代理加固、严格隔离、单 core + 多 proxy 及节点观测。后续按已确认的阶段范围开发，协议实测结论先回写 `docs/`，只按已知需求预留必要扩展点。
- **参考与许可策略**：当前阶段面向自托管场景，不启用许可证白名单或依赖许可门禁；允许参考同类开源项目的协议细节与踩坑经验，但须按 Vane 自身架构独立编写，不生搬硬套外部设计（若未来公开发行宽松许可证版本，须另行补回依赖许可审计）。

## 2. 模块边界（单向依赖底线）

修改或新增依赖前必须遵守以下单向依赖，禁止反向依赖或跨层泄露基础设施类型：

- `vane-core` → 无内部依赖
- `vane-drivers` → `vane-core`
- `vane-db` → `vane-core`
- `vane-proxy` → `vane-core`
- `vane-sync` → `vane-core`, `vane-drivers`, `vane-db`
- `vane-server` → 全部 5 个内部 Crate（唯一组合根）

## 3. 通用编码与安全规范

- 禁止 `unsafe` 代码；生产代码严禁 `.unwrap()` / `.expect()`（测试除外）；库 Crate 对外暴露类型化错误。
- 领域实体保持私有封装与不变量校验，外部数据还原不得绕过领域构造入口；状态与类型取值保持单一事实源。
- 严禁在日志、报错或响应中泄露 Token、Cookie、API Key 或密钥；超出安全整数精度范围的外部 ID 一律按字符串处理。
- 严禁删除或覆盖非 Vane 托管的本地文件；严禁在打开的数据库事务中发起外部网络请求。

## 4. 测试与验证门禁

- 核心行为、安全边界与并发/故障恢复改动必须补充对应单元或集成测试；外部 HTTP 交互使用离线 Mock 保证测试确定性。
- 依赖真实数据库的集成测试统一标记 `#[ignore]`，保证无库环境下本地默认测试直接绿灯；CI 独立启动数据库执行 `-- --ignored` 测试。
- **按变更类型执行检查**：
  - **纯文档变更**（含尚未初始化 Workspace 的启动阶段）：跳过 Cargo 命令，核对跨文档一致性、约束无冲突与链接有效。
  - **Rust / Cargo / 迁移脚本变更**：提交前必须全部通过：
    ```bash
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace
    ```

## 5. Git 提交与文档同步规范

- 采用英文 **Conventional Commits**：`<type>(<scope>): <subject>`
  - `type`：`feat` / `fix` / `refactor` / `perf` / `test` / `docs` / `chore` / `ci`
  - `scope`：`core` / `drivers` / `open115` / `db` / `sync` / `proxy` / `server` / `web` / `deps` / `deploy` / `ci`（跨模块可省略）
  - `subject`：英文祈使句、小写开头、无句末句号（如 `feat(sync): enforce four-gate delete budget`）
- 保持**原子提交**，不将无关重构与功能变更混入同一提交；表结构变更须与迁移脚本及数据映射一并提交。
- **文档同步**：凡涉及行为边界、接口契约、配置项或表结构变更，须在同一提交同步更新 `docs/` 对应章节，防止设计文档腐化。
- 严禁提交密钥、`.env`、本地配置或临时文件；如配置了本地 Git hooks，禁止使用 `--no-verify` 跳过检查。

## 6. 设计文档入口（改动前必读）

具体技术选型、工程落地配置、子系统规格、表结构与必测边界均沉淀在 `docs/`，修改对应模块前先阅读：

- 架构选型、工程配置、子系统规格、验收清单与必测边界：[docs/architecture.md](docs/architecture.md)
- PostgreSQL 18 约束、核心 10 表及 task_prewarm 扩展表契约、状态转移、锁守卫与备份运维：[docs/database.md](docs/database.md)
