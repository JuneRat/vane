# 本地意向恢复的独立管理入口

2026-12-10，接续根身份修复 `0dd482f` 与候选证据 `e9dbb1b`。本子批修复整体恢复核验失败时本地意向面板被隐藏的问题；前端与真实 HTTP/隔离 PostgreSQL 浏览器回归全部通过；新候选打包尚待完成。

## 问题与行为

整体 recovery 先核验凭据 catalogue 和内存结算；该阶段可返回 409，独立本地意向 API 仍能在 held 代次内受检读取。旧控制台仅在整体 review 成功返回且 local_intents 阻断大于零时显示文件面板，造成已有允许动作无法从控制台进入。

面板现在与凭据面板一样由 held 代次装配，不依赖整体核验结果；查询仍限定 WRITING/MOVING、20 项分页，逐条动作继续使用后端返回的允许集合、代次和摘要。代次变化重建面板，旧返回代次不能显示动作。取消确认零提交，处置后刷新列表、清除整体旧摘要，其他阻断仍独立保护。

本批只修改两个前端组件、配套编译资产、浏览器回归和文档；无 Rust、Cargo、SQL、迁移、API 或文件效果变化。当前 0dd482f 固定候选保留其已完成范围，本前端增量尚未纳入该镜像；打包时另从干净提交固定版本，不替换旧证据。

## 已复现的旧行为

新增离线 Chromium 回归在旧编译资产上实际执行 1 项，因整体核验 409 后缺少“核验本地意向 Retained.mkv”按钮而失败。脚本要求确认是该定位器的超时，环境失败或零用例不计复现。日志 `/tmp/vane-local-intent-management-red.log`，结果 `/tmp/vane-local-intent-management-red-results.json`，耗时 8.66 秒；本轮失败保留，不计通过。

## 已通过的源码验证

| 检查 | 结果 |
| --- | --- |
| `npm run typecheck` / `npm run lint` / `npm run build` | 全部通过，配套资产已同步 |
| 新增独立入口定向浏览器回归 | 1 项通过；属于下面完整 37 项，不重复累计 |
| `npm test` | 完整 37 项通过、0 项失败/跳过，覆盖取消、冲突、旧确认、分页、浏览器授权、CSP 和移动布局 |
| `npm run test:e2e` | 1 项 Rust 集成包装/5 个真实 HTTP 浏览器场景全部通过，0 项忽略/跳过；独立 UUID PostgreSQL 数据库已清理 |
| 本地文档链接/章节锚点与 `git diff --check` | 通过 |

新增场景实际覆盖整体 409、本地与凭据入口并存、代次变化清除旧确认、错代次返回拒绝、取消零提交、当前代次明确处置、列表刷新及凭据仍保护。390 像素截图 `target/web-console-review/local-intent-independent.png` 已检查，两个独立面板与动作可读，无横向溢出；错误通知保留的是测试中的错代次拒绝。

源输入（排除生成资产）指纹 `0e7e8e3a72d9df1c945f1945d8f163cc5eac058fa4c638cc91b67249986ddcbc` 在检查前后相同。build 重新生成已跟踪资产后，完整源码指纹为 `f61533dce16cc8b7690c4e0a7703f6365c5743536ec9f7bcb643f98f77ff186e`，定向、完整离线浏览器和真实后端前后均保持；没有在验证后修改前端、Rust、Cargo、SQL 或部署 Python。相对根修复 `0dd482f` 的 crates/Cargo/部署脚本零差异，未重复完整 Rust 门禁；真实后端使用 `CARGO_BUILD_JOBS=2` 串行、`CARGO_NET_OFFLINE=true` 编译与执行。

结果 `/tmp/vane-local-intent-management-results.json`，日志前缀 `/tmp/vane-local-intent-management-`。初次完整真实后端测试已通过，但汇总脚本误要求 `# pass 1` 输出；单独复验真实进程退出 0、Rust 1 项与浏览器 5 项再次通过，检查器又将 tuple 与 list 直接比较，造成汇总假失败。已按真实退出码、标准化结果和源码指纹纠正，原汇总 97 分别保留于 `e2e_harness_initial/e2e_harness_recheck`，两轮日志均保留；未通过的汇总不冒充验收结果。最终成功日志 `/tmp/vane-local-intent-management-e2e-recheck.log`。

## 待固定管理增量候选

本批前端行为须纳入后续干净提交的 `git archive` 镜像。当前 `0dd482f` 候选继续保留[根身份与完整恢复复验范围](recovery-root-identity-2026-12-10.md)；固定新版本、镜像 ID 和打包验证后再同步当前候选。


所有浏览器、数据库、文件和 Docker 对象均为独立测试范围，外部网盘响应为 Mock。真实实例、网盘写入、Missing 协议和性能/NAS 保持原边界。
