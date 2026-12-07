# 管理控制台重构记录（2026-12-03）

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

本次按已确认的控制台重构方案实施，承接 0.3.0 封板后的管理台工作，不修改阶段标签，不引入数据库迁移，不改变 Direct Play 与透明回源的边界。

## 实现范围

- 后端：管理写操作非阻塞锁与显式释放、账号事务与重授权守卫、事件扫码后台状态机、共享 HTTP 客户端、列表批量聚合、总览/任务摘要、持久化运行回执、文件多状态筛选、待审分页、严格写 DTO，以及 `admin/` 领域模块拆分。
- 前端：`api/lib/hooks/components/pages` 分层、Hash 路由、401 会话终止、页面局部查询与写反馈、受控草稿、统一目录选择/扫码、详情页签、原生 dialog、Tailwind v4/Lucide、浅深色与移动导航。
- 兼容：静态入口保持 `/`、`/assets/app.js`、`/assets/app.css`，继续单二进制嵌入与严格 CSP。旧冲突查询保留；接口新增字段与返回码见 [架构 §7.5](../../reference/architecture-baseline.md#75-管理-web-ui-与运维接口)。

## 对方案的必要细化

1. 保留同步、预热和事件采集工作器的执行期会话锁。原方案“所有 Advisory Lock 期间不得 HTTP”的字面表述与已有执行互斥协议冲突；本次将管理凭据探测移到锁外，所有路径继续禁止事务内外部 HTTP。锁生命周期见 [数据库 §5.2](../../reference/database-baseline.md#52-会话级-advisory-lock-守卫pgadvisorylockguard)。
2. 已经 REAUTH_REQUIRED 的账号同时拒绝管理端 ACTIVE 与 DISABLED 写入；仅拒绝 ACTIVE 仍可能经 DISABLED 绕过失效标记。
3. 新增聚合计数、事件积压计数及待审版本使用字符串，避免 JavaScript 安全整数精度损失。
4. 运行受理时即持久化初始断点，使 `run_id` 可立即读取，并覆盖受理后、执行前中断的恢复窗口。暂停运行的回执包含原 ID 与实际模式。

## 验证入口

- 默认 Rust 门禁：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
- 隔离 PostgreSQL 18：`VANE_TEST_DATABASE_URL` 指向专用测试库；`pg_admin` 与 `pg_webhook` 覆盖管理锁争用、事务回滚、重授权、后台扫码并发、聚合与分页、大整数、持久化准入及恢复；同步/数据库既有 ignored 套件验证锁与运行恢复。
- 前端：`npm ci --ignore-scripts`、typecheck、lint、build、`npm test`。离线 Playwright 保留原有 22 项业务回归，增加 401 生命周期、独立 Webhook 401、停用 FULL 确认与运行深链、过期账号/归一化草稿、390px/1440px 浅深色布局；所有用例使用真实 CSP 响应头并检查浏览器错误与 CSP 违规。
- Linux 构建：`docker build --target web .` 验证 Tailwind v4 的原生可选依赖在 `npm ci --ignore-scripts` 下可用。构建产物提交于 `web/dist`；回归截图仅生成在已忽略的 `target/web-console-review/`。

部署需重建含本次后端和前端产物的镜像。本批次采用内存 Admin Token；2026-12-06 已由 [可撤销浏览器会话](../../browser-sessions.md) 替代，刷新可恢复，令牌不持久化到浏览器存储。

## 运维参考页配置指引修正（2026-12-06）

`#/operations/reference` 将原「告警接收地址 / 环境变量留空关闭」替换为「日常策略 / 前往全局设置」。说明四组策略分别保存、数据库覆盖启动配置，以及关闭通知、空规则和 0 保留限制仍是显式覆盖；恢复静态配置使用当前已加载的启动值，SIGHUP 保留数据库覆盖。部署密钥、内部解析、指标与备份命令仍保留在参考表中。契约见 [日常策略](../../admin-policies.md)。

本批 typecheck、lint、build 及完整 93 项离线浏览器回归通过，既有运维导航用例新增全局设置跳转和返回验证；390px 浅色、1440px 深色参考页截图已核对，四种尺寸/主题组合均通过布局回归。`docker build --target web .` 的 Linux / Node 24 构建通过，JS、CSS、HTML 的 SHA-256 与提交的本地构建产物一致。本批仅修改前端指引及导航，不作为候选镜像或 NAS/播放器验收。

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

按后续确认，全站统一 Tailwind v4 工具类：`style.css` 从 1,034 行收敛到 75 行主题令牌与基础设置；显式限制扫描来源为源码与入口 HTML。按钮、表单字段、进度条及键值对共用薄组件，未使用的 EmptyState/Collapsible 封装移除。账号、服务器、任务和媒体库绑定编辑器分别归入领域目录。维护规则见 [前端说明](../../../web/README.md)。

完成文件详情键值对排版、全局关闭刷新覆盖运行详情、总览配额刷新、审批/增量/扫描局部防重入、审批筛选提示/清除/分页重置、目录自动加载与取消、数字字符串草稿、统一时间/冷却/账号徽标。扫码失败返回安全原因并由前端展示；401 同时取消尚未确认的弹窗操作。

收尾验证：Rust 默认测试 272 通过、135 忽略；fmt 与 Clippy 通过；隔离 PostgreSQL 管理与 Webhook 集成测试 45 + 4 通过。新增测试覆盖扫码失败脱敏、重建会话、关闭刷新、连续提交、审批深链、空数字草稿、401 弹窗退出与文件详情键值对几何布局。前端 typecheck、lint、build 和 35 项离线 Playwright 通过（含真实 CSP 与移动/桌面浅深色）。Linux Web 阶段构建通过。

最终未压缩产物：`app.js` 370,486 字节，`app.css` 23,371 字节。本机与 Linux 构建的两份资源 SHA-256 分别一致；Tailwind 扫描范围不再受文档或测试内容影响。临时 PostgreSQL 容器已清理。构建仍保持原有三条静态资源路由和严格 CSP。

## 显示细节收尾（2026-12-04）

运行明细的路径单独换行，避免与时间粘连。配额熔断状态统一显示“正常 / 熔断中 / 恢复探测”，匹配状态时兼容大小写；无采样时保留提示，未知状态显示原文。账号状态的三处展示及托管文件类别补齐原值兜底。该轮作为独立前端修复承接既有 `9d7e258` 归档。

验证：前端 typecheck、lint、build 及 35 项离线 Playwright 全部通过，覆盖真实 CSP 与移动/桌面浅深色布局；移动端截图确认时间与路径分行显示。Linux ARM64 Web 阶段构建通过，本机与 Linux 的 HTML、JS、CSS 产物 SHA-256 一致。

## 逻辑问题修复（2026-12-05）

修复控制台审查中的 14 项问题：监听端口校验、运行深链与分页漏项、云下载全局刷新和不确定结果重试、全部任务视图的单文件修复、事件队列重复反馈与并发提交、查询错误路径隔离、总览加载/失败/空态、媒体服务器草稿与连接测试一致性、绑定手动刷新与读取锁、历史页轮询、审批末页判断、草稿离开保护、锁定任务账号显示与计划预设同步，以及文件大小统一格式化。行为边界见 [架构 §7.5](../../reference/architecture-baseline.md#75-管理-web-ui-与运维接口)。

新增 8 项离线浏览器回归，并扩展既有云下载用例；覆盖非法端口阻止请求、深链完整分页、事件单次刷新/防重入、单文件修复归属与大整数、查询错误隔离、总览状态、绑定刷新、审批 200/201 条边界，以及切页/页签/前进后退的草稿保护。既有预热离开用例补入显式丢弃确认。

验证：`npm run typecheck`、`npm run lint`、`npm run build`、64 项离线 Playwright（真实 CSP、移动/桌面及浅深色）全部通过；`docker build --target web .` 通过。已重新生成 `web/dist`。本轮仅修改前端与文档，无 Rust、Cargo 或迁移脚本变更。

### 复查边界收口（2026-12-05）

确认离开弹窗期间的浏览器历史移动，统一在确认结束后按实际位置恢复；确认仍执行初次请求的目的页，取消保留当前编辑器及草稿。历史标记绑定当前页面会话与序列，未标记/旧序列条目无法推算方向时原位恢复 URL 并重建序列；恢复事件缺失时有界退回同一路径，避免跳转锁永久占用。监听 `popstate` 同时覆盖同 URL 的历史移动，无 `href` 的锚点不参与路由拦截。

云下载的不确定结果重试按钮仅在链接与保存目录仍匹配原批次时显示，改回原批次仍保留重复提交保护。端口改为 `type="text" inputMode="numeric"`，保留 `e` / `-` 等非法输入供修正，继续通过 `portValue()` 阻止非法提交。

新增 9 项离线回归，覆盖弹窗期间连续前进/后退的确认与取消、登录前未标记历史、同 URL 历史移动、恢复事件缺失、无 `href` 锚点与云下载批次变化；既有端口用例补充真实非法键入。前端 typecheck、lint、build、73 项 Playwright 及 Linux Docker Web 构建全部通过，`web/dist` 已同步。

## 上手引导、信息聚焦与表单改进（2026-12-05）

按三个独立批次完成，沿用浅深色主题、Tailwind v4 语义令牌、严格 CSP 和既有后端接口：

1. 初始化检查清单与核心配置导航顺序；创建服务器/任务后直达详情；首次手动扫描提示、任务绑定/事件摘要及待审入口。检查使用既有 `has_records`，不把存在记录解释为成功完成全量扫描。验证 75 项离线回归。
2. 紧凑页头与移动导航浮层；运行/文件/自检状态色、带语义说明的导航角标；轻量账号列表及详情资料/配额；全局播放观测与名称映射；播放诊断折叠范围说明；运维页签深链与运行时长。验证 77 项离线回归。
3. 账号高级参数折叠、中文 IP 作用域；服务器映射示例和关联任务；预热开关及计划排版；目录限高、面包屑与单页分页隐藏；审批任务筛选和驳回说明；事件运行深链、自检绑定标识、可复制 Toast 及术语统一。最终验证 79 项离线回归。

每批 typecheck、lint、build、完整 Playwright 和 `docker build --target web .` 均通过，并同步 `web/dist`。回归覆盖真实 CSP、无浏览器异常、390px/1440px 浅深色布局；新增用例验证初始化状态变化与隐藏、创建后草稿解除与跳转、账号资料/配额请求只在详情触发、移动导航不推移正文、运维前进/后退、关联入口及账号预选。目录测试另覆盖长名称滚动与单页分页隐藏，审批测试通过下拉切换任务并确认分页重置。

截图保留在已忽略的 `target/web-console-review/`、`target/web-account-review/`、`target/web-playback-review/` 等目录；人工检查总览、账号设置、任务同步/预热、媒体服务器及运维参考页的移动/桌面浅深色效果。本轮仅前端与文档变更，无 Rust、Cargo 或迁移脚本变更。

### UI 复查收尾（2026-12-05）

账号高级参数在原生校验失败时自动展开，让浏览器聚焦非法字段，覆盖清空、上下限错误及已有超限配额。运维页签切换保留外层组件、键盘焦点和任务列表；仅自检查询参数变化时重建局部表单，保持深链选择与旧结果隔离。定点联调表单独立挂载，离开页签仍清空输入及 Webhook Secret。媒体服务器删除区域移到关联任务和播放观测之后，沿用原有确认、提交锁与草稿守卫；播放诊断和运维提示统一使用“媒体服务器”。

新增 3 项离线回归，覆盖隐藏非法字段的展开/聚焦及修正后提交、方向键连续切换与首尾循环、任务列表复用/手动刷新、联调密钥清空；扩展既有深链参数变更和删除区位置检查。typecheck、lint、build、82 项 Playwright 及 `docker build --target web .` 全部通过，真实 CSP 与浏览器异常检查通过。已同步 `web/dist`，人工复核账号设置和服务器详情的 390px/1440px 浅深色截图。

## 控制台彻底视觉与信息架构重构（2026-12-06）

按用户要求对管理台进行视觉与交互彻底重构，采用现代极简设计系统（Zinc 中性浅深色表面 + 单色高对比主操作按钮 + 靛青焦点与语义状态胶囊），严格遵守 `style-src 'self'` CSP 与浏览器会话/CSRF 安全模型：

- **信息架构收敛（11 项 → 6 项领域内聚的一级导航）**：
  - `总览`：4 步快速开始引导条、4 项核心 KPI、统一待办收件箱、近期同步运行（侧滑详情抽屉）、播放分流与存储源配额水位。
  - `同步任务`：任务列表直接呈现 `summary.bound_servers` 与 `summary.prewarm_*` 状态徽章，支持侧滑快捷扫描抽屉；新建任务整合为 3 步向导（目录 → 媒体库绑定与预热 → 过滤规则）；任务详情统一为 4 页签（同步与事件 / 媒体库与预热 / 文件与审批 / 规则与设置）。
  - `存储`（`#/storage/{sources|downloads|drivers}`）：顶部 3 页签统一承载 `存储源`（管理已接入存储实例，「添加存储源」按驱动选择对应接入流程，未配置 App ID 时保留弹窗内快捷补填）、`云下载`（按驱动能力筛选目标源、集中展示离线配额与任务队列、支持一键选用同步任务目录及「脚本接入参数」脱敏复制抽屉）、`驱动配置`（115 OpenAPI App ID 等驱动级全局凭据，预留多驱动能力元数据 `lib/drivers.ts`）。
  - `媒体与播放`：合并媒体服务器、播放诊断与分流/直链改写规则；媒体服务器页新增「生效代理路由预览」，按 `Host 优先 → 端口兜底` 展示实际命中并高亮 Host 抢占兜底提示；播放失败与运行/文件详情改用右侧滑出抽屉。
  - `活动与文件`：统一聚合运行记录、托管文件、删除审批与实时脱敏日志。
  - `系统设置`：左侧二级子导航聚合通知告警、历史保留、部署自检、定点入库联调、服务与代理节点及运维参考。
  - 全部旧 Hash 路由（`#/accounts`、`#/accounts/:id/offline`、`#/downloads`、`#/settings/drivers`、`#/servers`、`#/playback`、`#/runs`、`#/files`、`#/approvals`、`#/logs`、`#/operations`）保留透明兼容映射，并新增 `⌘K / Ctrl+K` 全局快捷命令面板。
- **轻量后端扩展**：`vane-db::repos::console::task_summaries` 仅增补向后兼容的只读摘要字段（`bound_servers`、`prewarm_enabled`、`prewarm_auto_new`、`prewarm_manual_requested`、`prewarm_status`、`prewarm_automatic_pending`），无表结构迁移。
- **验证结果**：
  - 前端：`npm --prefix web run typecheck`、`lint`、`build` 及 11 项离线 Playwright 浏览器回归全部通过（覆盖浏览器会话/CSRF、6 工作区及旧路由兼容、`⌘K` 面板、生效代理路由表、3 步新建任务向导、列表预热/绑定徽章、快捷扫描/文件/失败侧滑抽屉、就地 115 App ID、严格 CSP 及 390px/1440px 浅深色布局）。`node --check web/tests/real-backend.e2e.mjs` 通过。
  - 后端：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（404 通过，0 失败，216 按约定忽略）全部通过；隔离 PostgreSQL 18 上的 `pg_admin` `console_cases` 7 项集成测试（含新增 `task_summary_includes_bound_servers_and_prewarm_status`）全部通过。
  - 容器：`docker compose build vane`（含 Linux Node 24 前端构建与 Rust release 编译）及本地 `vane:local` 重建启动与健康检查通过。
