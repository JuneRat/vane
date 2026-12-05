# L0 确定性静态扫描报告 (Static Scan)

> 日期：2026-12-05（Asia/Shanghai）；基线为 `1149771a746b60ab91fdc4ec07685adafc40a3b8` 加当前未提交改动。以下只记录本次实际执行结果；没有工具输出不等于不存在问题。

## 扫描边界与工具问题

- prepare 脚本执行一次并正常结束，但第 52/53 行报 `[: too many arguments`：脚本中混入了 `\vert{}\vert{}`，导致遗漏 web 和错误的技术栈名称。已在审计文档内补齐，未修改脚本或业务代码。
- 下方 Clippy 输出为 `cargo clippy --all-targets --message-format=short`，显示工作区六 Crate 检查完成、无告警。原脚本会吞掉子命令退出码，不能把脚本的成功退出单独当作检查通过依据；这里依据具体 Finished 输出。
- 该命令不等于项目完整提交门禁：本次没有另行执行 fmt、`-D warnings` 严格 Clippy、workspace tests、真实 PG、镜像恢复或浏览器测试。仅产生审计文档，不执行提交。
- `cargo-audit` 与 `gitleaks` 不可用；没有运行在线 npm audit。本轮不作“依赖无漏洞”或“仓库无秘密”的结论。

## [root] Rust: cargo clippy
```text
    Checking vane-core v0.4.0-dev (/Users/sun/Code/vane/crates/vane-core)
   Compiling vane-server v0.4.0-dev (/Users/sun/Code/vane/crates/vane-server)
    Checking vane-db v0.4.0-dev (/Users/sun/Code/vane/crates/vane-db)
    Checking vane-drivers v0.4.0-dev (/Users/sun/Code/vane/crates/vane-drivers)
    Checking vane-proxy v0.4.0-dev (/Users/sun/Code/vane/crates/vane-proxy)
    Checking vane-sync v0.4.0-dev (/Users/sun/Code/vane/crates/vane-sync)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1m 49s
```

## [web] 补充离线检查

| 检查 | 工作目录与命令 | 结果 |
| --- | --- | --- |
| TypeScript | `web/`：`./node_modules/.bin/tsc --noEmit` | exit 0，无输出 |
| ESLint | `web/`：`./node_modules/.bin/eslint src` | exit 0，无输出 |

## 依赖方向与工程约束

逐一核对根清单、六个 Crate 清单与 CI：未发现内部生产依赖逆向或循环；成员均继承工作区 lint；Rust 工具链固定，CI 有 DAG 检查和独立 PG 18 ignored 测试。此项为清单审阅，没有额外运行 DAG 测试。

## Sidecar 快照容量模型

对源码声明的 JSON 字段形状作离线紧凑编码测量：40 个媒体实例，每实例携带相同的 1000 个 `[UUID, /media/tasks/00000]` 任务根，各实例仅授权一个任务，得到 **2,491,619 bytes**，超过客户端 `BODY_LIMIT = 2,097,152 bytes`。这些数量低于 `checked_with_revision` 的 256 实例 / 每实例 10000 根限制。

这是序列化体积模型，未启动 Rust 服务、未创建数据库实体、未验证端到端行为；用于支撑 [CODEX-L1-04](codex/01-macro.md#codex-l1-04p2快照重复传输全任务根与总大小限制不匹配) 的容量分析，不能当作实机性能测量。
