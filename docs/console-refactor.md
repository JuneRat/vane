# 管理控制台重构记录（2026-12-03）

本次按已确认的控制台重构方案实施，承接 0.3.0 封板后的管理台工作，不修改阶段标签，不引入数据库迁移，不改变 Direct Play 与透明回源的边界。

## 实现范围

- 后端：管理写操作非阻塞锁与显式释放、账号事务与重授权守卫、事件扫码后台状态机、共享 HTTP 客户端、列表批量聚合、总览/任务摘要、持久化运行回执、文件多状态筛选、待审分页、严格写 DTO，以及 `admin/` 领域模块拆分。
- 前端：`api/lib/hooks/components/pages` 分层、Hash 路由、401 会话终止、页面局部查询与写反馈、受控草稿、统一目录选择/扫码、详情页签、原生 dialog、Tailwind v4/Lucide、浅深色与移动导航。
- 兼容：静态入口保持 `/`、`/assets/app.js`、`/assets/app.css`，继续单二进制嵌入与严格 CSP。旧冲突查询保留；接口新增字段与返回码见 [架构 §7.5](architecture.md#75-管理-web-ui-与运维接口)。

## 对方案的必要细化

1. 保留同步、预热和事件采集工作器的执行期会话锁。原方案“所有 Advisory Lock 期间不得 HTTP”的字面表述与已有执行互斥协议冲突；本次将管理凭据探测移到锁外，所有路径继续禁止事务内外部 HTTP。锁生命周期见 [数据库 §5.2](database.md#52-会话级-advisory-lock-守卫pgadvisorylockguard)。
2. 已经 REAUTH_REQUIRED 的账号同时拒绝管理端 ACTIVE 与 DISABLED 写入；仅拒绝 ACTIVE 仍可能经 DISABLED 绕过失效标记。
3. 新增聚合计数、事件积压计数及待审版本使用字符串，避免 JavaScript 安全整数精度损失。
4. 运行受理时即持久化初始断点，使 `run_id` 可立即读取，并覆盖受理后、执行前中断的恢复窗口。暂停运行的回执包含原 ID 与实际模式。

## 验证入口

- 默认 Rust 门禁：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
- 隔离 PostgreSQL 18：`VANE_TEST_DATABASE_URL` 指向专用测试库；`pg_admin` 与 `pg_webhook` 覆盖管理锁争用、事务回滚、重授权、后台扫码并发、聚合与分页、大整数、持久化准入及恢复；同步/数据库既有 ignored 套件验证锁与运行恢复。
- 前端：`npm ci --ignore-scripts`、typecheck、lint、build、`npm test`。离线 Playwright 保留原有 22 项业务回归，增加 401 生命周期、独立 Webhook 401、停用 FULL 确认与运行深链、过期账号/归一化草稿、390px/1440px 浅深色布局；所有用例使用真实 CSP 响应头并检查浏览器错误与 CSP 违规。
- Linux 构建：`docker build --target web .` 验证 Tailwind v4 的原生可选依赖在 `npm ci --ignore-scripts` 下可用。构建产物提交于 `web/dist`；回归截图仅生成在已忽略的 `target/web-console-review/`。

部署需重建含本次后端和前端产物的镜像。管理员 Token 仍只在内存中；刷新浏览器后需重新输入。

## 首轮验收结果

2026-12-03 完成：

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace` | 271 通过；134 项需外部环境测试按约定忽略 |
| `pg_admin` / `pg_webhook`（PostgreSQL 18，`--ignored --test-threads=1`） | 44 + 4 通过 |
| `pg_integration` / `pg_reconcile` / `incremental_pg` / `sync_pg`（Workspace 选择指定测试目标） | 82 通过 |
| `npm ci --ignore-scripts`、typecheck、lint、build | 全部通过 |
| 离线 Playwright | 27 通过；全用例 CSP 检查、页面错误检查通过 |
| `docker build --target web .` | Linux 构建通过 |

PostgreSQL 回归使用本次专用临时容器；数据库与同步测试命令使用 `cargo test --workspace --test pg_integration --test pg_reconcile --test incremental_pg --test sync_pg -- --ignored --test-threads=1`，沿用 Workspace 依赖特性集合。本次未执行需单独运维环境的备份演练或真实云端协议测试。

## 工具类统一与收尾（2026-12-03）

按后续确认，全站统一 Tailwind v4 工具类：`style.css` 从 1,034 行收敛到 75 行主题令牌与基础设置；显式限制扫描来源为源码与入口 HTML。按钮、表单字段、进度条及键值对共用薄组件，未使用的 EmptyState/Collapsible 封装移除。账号、服务器、任务和媒体库绑定编辑器分别归入领域目录。维护规则见 [前端说明](../web/README.md)。

完成文件详情键值对排版、全局关闭刷新覆盖运行详情、总览配额刷新、审批/增量/扫描局部防重入、审批筛选提示/清除/分页重置、目录自动加载与取消、数字字符串草稿、统一时间/冷却/账号徽标。扫码失败返回安全原因并由前端展示；401 同时取消尚未确认的弹窗操作。

收尾验证：Rust 默认测试 272 通过、135 忽略；fmt 与 Clippy 通过；隔离 PostgreSQL 管理与 Webhook 集成测试 45 + 4 通过。新增测试覆盖扫码失败脱敏、重建会话、关闭刷新、连续提交、审批深链、空数字草稿、401 弹窗退出与文件详情键值对几何布局。前端 typecheck、lint、build 和 35 项离线 Playwright 通过（含真实 CSP 与移动/桌面浅深色）。Linux Web 阶段构建通过。

最终未压缩产物：`app.js` 370,486 字节，`app.css` 23,371 字节。本机与 Linux 构建的两份资源 SHA-256 分别一致；Tailwind 扫描范围不再受文档或测试内容影响。临时 PostgreSQL 容器已清理。构建仍保持原有三条静态资源路由和严格 CSP。

## 显示细节收尾（2026-12-04）

运行明细的路径单独换行，避免与时间粘连。配额熔断状态统一显示“正常 / 熔断中 / 恢复探测”，匹配状态时兼容大小写；无采样时保留提示，未知状态显示原文。账号状态的三处展示及托管文件类别补齐原值兜底。该轮作为独立前端修复承接既有 `9d7e258` 归档。

验证：前端 typecheck、lint、build 及 35 项离线 Playwright 全部通过，覆盖真实 CSP 与移动/桌面浅深色布局；移动端截图确认时间与路径分行显示。Linux ARM64 Web 阶段构建通过，本机与 Linux 的 HTML、JS、CSS 产物 SHA-256 一致。
