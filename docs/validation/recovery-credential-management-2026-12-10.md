# 凭据恢复管理闭环验证

2026-12-10，接续复制执行提交 `0778117`，分支 `codex/admin-policies-sessions-e2e`。本记录只覆盖本地管理子批；最终门禁全部通过，隔离数据库与外部 HTTP Mock 的范围保持。

## 本批行为

持久列表覆盖活动 pending、未完成准备和历史完成回执；恢复 API、CLI 与控制台接入准备、复制核验、整套复制、完成及独立终态结算。动作沿用同一应用服务；账号/当前代次/摘要/固定动作及显式确认经过受检入口，原文件与旧尝试保留，整体开放仍独立。

## 验证范围

离线 CLI 子进程核对每个阶段的精确参数和正文、字符串大整数、错误参数零 HTTP、冲突/超时不重试和脱敏。隔离 PostgreSQL 核对完整 HTTP 链路、旧摘要/授权/身份拒绝、非法确认零文件效果、历史回执重启和新 epoch 接续；浏览器会话覆盖各阶段 CSRF 与同源。复制执行的回执丢失用例改为实际管理路由，证明整体核验 409 后仍可读回持久终态并独立结算。

Playwright 离线浏览器覆盖逐阶段确认、取消零提交、冲突后清除旧摘要、完整副本只允许完成、丢失完成响应后接续、20 条分页、错误 epoch/完成身份拒绝、字符串身份和 390px 布局。所有外部 HTTP 为离线 Mock；没有真实网盘写入、RC8/NAS/媒体目录切换。

## 最终检查

本批 Rust/Cargo/SQL/前端源码、测试与构建产物的 SHA-256 指纹为 `38bc70e5076c8bcca2326342de4623fb842fa86944b04d580d261d162891dcc5`，最终检查前后相同。`CARGO_BUILD_JOBS=2` 串行执行；Cargo 使用本地缓存 `--offline`，没有跳过目标。

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| `cargo test --workspace --offline` | 656 项通过、416 项默认忽略，11 组 doc-tests 完成 |
| `cargo check --workspace --lib --bins --offline` | 通过，无 `test-hooks` 生产目标 |
| 隔离 `pg_admin recovery_cases -- --ignored --test-threads=1` | 45 项通过 |
| 隔离 `pg_admin session_cases:: -- --ignored --test-threads=1` | 8 项通过，含凭据各阶段 CSRF/同源 |
| 前端 typecheck/lint/build | 全部通过 |
| `npm test` | 36 项离线浏览器测试通过 |
| `npm run test:e2e` | 真实后端 HTTP/隔离 PostgreSQL 浏览器链路 1 项通过 |
| 本地文档链接/章节锚点、`git diff --check` | 通过 |

PostgreSQL 入口使用 `vane_credential_auth_storage_01a25b78`，各恢复/会话用例由测试生成独立数据库并清理。管理测试没有接触真实 Vane 数据。汇总保存于 `/tmp/vane-credential-management-final-results.json`，逐项日志前缀 `/tmp/vane-credential-management-final-`。

首轮收尾脚本误用 `sessions::` 过滤，执行零项并被非零用例门禁以 97 拒绝；此轮不计通过。改为实际模块名 `session_cases::` 后执行 8 项，继续前端和真实后端检查；源码指纹保持不变。390px 截图与浏览器断言确认无横向溢出。

## 后续边界

固定候选仍为 `fbf2924`，不包含恢复增量。成套 `/data` 备份清单、三种密钥及部分/完整尝试的隔离还原、新 restore-id、fresh 同身份授权、最终开放/播放和新候选固定继续下一子批。Missing 真实协议、真实实例切换和容量仍按[当前状态](../status.md#r3-当前剩余范围)保留。
