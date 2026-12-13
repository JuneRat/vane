# 浏览器连接真实后端的贯通回归

更新日期：2026-12-14。本批覆盖日常策略、浏览器会话及持久手动请求，使用真实 Vane 控制面、播放代理、内部解析监听器和临时 PostgreSQL 18 数据库。

## 覆盖范围

`crates/vane-server/tests/browser_e2e.rs` 启动正式 `App` 组合根，注册原生 `Open115Driver`；`web/tests/real-backend.e2e.mjs` 用 Chromium 操作嵌入前端、访问真实 HTTP API，未拦截或替换 Vane 响应。以下流程共用同一隔离环境：

1. 在任务界面从模拟网盘根目录进入 `/Movies`，选择当前目录并核对创建结果的目录 ID 为字符串 `9`，读取并绑定媒体库、手动扫描 `/`，等待持久请求 `succeeded` 与真实运行 `COMPLETED`，打开文件详情核对字符串 ID `9007199254740993`；刷新后通过真实 HttpOnly Cookie 恢复页面，写请求使用 CSRF nonce。未确认提交可以在标签页保存幂等键，成功回执后清除，凭据不写浏览器存储。
2. 使用有权客户端身份访问代理的 Emby `stream`，验证单跳 `302`、Location 和浏览器跟随后本地 CDN 的 `200`/响应正文。
3. 在映射及取链缓存已填充后，验证无令牌 `401`、有效但无项目权限 `404`、失效令牌 `401`；从管理界面移除绑定后，原有权令牌立即 `404`。拒绝响应无 Location，不能再取链、访问 CDN 或回源中继媒体。
4. 规则试跑扩展：创建任务前对未保存的排除目录规则试跑，确认返回真实命中原因且任务列表仍为空；播放规则编辑器对模拟用户 ID/IPv6 试跑，确认首条命中及缺身份默认回退，已保存策略/修订与 CDN 请求数均不变。
5. 刷新保留请求深链；停用任务后提交等待请求并在界面取消，确认 `cancelled` 且未分配运行；缺少 CSRF 的提交被拒绝。取消结算后在界面按原目标新键重试，核对相同目录 ID/路径、只提交新键、同键回放和刷新后的原请求深链；随后取消新请求，仍不分配运行。

浏览器完成后，Rust 从 PG 仓储独立读取 ACTIVE 文件和 FULL/COMPLETED 运行，核对本地 STRM 的完整字节、字符串文件 ID、play key 和解除绑定的落库结果。同目录的非托管标记文件须原样保留。115 协议夹具的 `downurl` 总调用数和 CDN 媒体请求数均须为 1，并核对取链/下载的 UA 一致及 CDN 无管理员/媒体凭据。

## 外部边界

115 OpenAPI、Emby 权限预言机及 CDN 使用回环 HTTP 协议夹具，以离线、确定性的响应验证原生适配器；有效但无权身份由 Emby `200 + Items: []` 表示。Admin API、会话校验、路由配置发布、同步引擎、取链缓存、数据库和磁盘操作均为真实实现。

生产直链校验拒绝回环 IP 和 localhost。夹具 Location 使用保留测试域名 `cdn.vane.test`；浏览器配置一个只转发这条 CDN GET 的回环 HTTP 代理，将请求送往本地 CDN 夹具，Vane 的回环监听器显式绕过该代理。浏览器原生跟随 302，全部响应均通过真实 HTTP 传输，不使用 Playwright route/fulfill。不更改生产校验，不依赖公共 DNS，也兼容会代理非 localhost 浏览器 HTTP 的开发环境。播放采用独立页面顶层导航，保留管理台 `connect-src 'self'` CSP。

这验证 HTTP 播放路由与授权、302 跟随及外部 CDN 夹具响应，未验证浏览器到真实 CDN 的 DNS/网络、媒体解码、真实 115/Emby 容器扫描、播放器或 NAS 真机验收。既有 [客户端检查表](client-acceptance.md) 和 [候选验收](history/acceptance/acceptance-0.4-candidate.md) 仍按各自声明范围执行。

## 执行方式

需要 Cargo、Node.js 24、已安装的 Playwright Chromium，以及带 `CREATEDB` 权限的 PostgreSQL 18 测试身份。提供的是专用测试 PG 连接，夹具为每次运行创建 `vane_browser_<UUID>` 数据库，只在新库中迁移和写入，不迁移提供的基础库。成功、测试失败或常规超时后先停止 Vane 监听器及后台工作，再 `DROP DATABASE ... WITH (FORCE)`，并清理临时目录。

从 `web/` 执行：

```sh
npm ci --ignore-scripts
npx playwright-core install --only-shell chromium
npm run build
VANE_TEST_DATABASE_URL='postgres://vane:fixture-password@127.0.0.1:5432/vane' npm run test:e2e
```

连接串示例使用虚构测试密码，应替换为临时 PG 的连接。Linux 安装浏览器时加 `--with-deps` 安装系统库；`PLAYWRIGHT_CHANNEL` 可选择已安装的 Chromium 通道，`VANE_TEST_NODE` 可指定 Node 可执行文件。编译默认限制为 2 个并发任务，避免编译与浏览器争用资源。

也可从仓库根直接执行：

```sh
CARGO_BUILD_JOBS=2 cargo test -p vane-server --test browser_e2e -- --ignored --nocapture
```

此命令同样需要 `VANE_TEST_DATABASE_URL`。显式执行缺少 PG、CREATEDB、Node 或 Chromium 时会失败并说明前置条件，不把未执行算作通过。Rust 用例标记 `#[ignore]`，默认 `cargo test --workspace` 无需 PG/Node/浏览器；JS 文件不匹配 `*.test.mjs`，默认 `npm test` 继续执行离线浏览器回归。

CI 的 PostgreSQL 集成作业使用临时 `postgres:18-alpine` service，安装 Node/Chromium 后通过既有 `cargo test --workspace -- --ignored` 执行该用例。离线前端作业仍验证源码构建与已提交 `web/dist` 一致。

## 本批验证记录

2026-12-06 本地验证通过：fmt、全 Workspace Clippy（`-D warnings`）、默认 Rust 399 项通过/213 项按约定忽略；前端 typecheck/lint/build 和完整 93 项离线浏览器回归通过，重建 `web/dist` 无差异。显式执行 PG18 贯通夹具通过，覆盖上述 3 条流程（Node 计入父项共 4 项通过，Rust 夹具 1 项通过）。缺少 PG 连接的入口明确以状态 1 失败；成功和失败运行后的专属测试库数量均为 0。CI 配置解析和所改文档的 90 条本地文件链接核对通过。本批未执行新的候选镜像恢复演练或 NAS/播放器真机验收。

## 2026-12-07：目录选择字段回归

目录 ID 输入框与「浏览目录」按钮组合展示时，必须保留明确的可访问名称「远端根目录 ID」，避免按钮文字混入字段标签。真实后端浏览器回归继续使用准确标签填写目录 ID，覆盖创建向导、预演过滤、绑定、同步入库、Cookie 会话、一次真实 302 及权限拒绝。

创建向导第二步切换到第三步时取消该次点击的默认提交动作，防止 React 将「下一步」复用为「创建同步任务」按钮后意外保存。离线浏览器用例验证切步不发创建请求、大整数目录 ID 按字符串传递、显式创建才保存过滤草稿；真实 HTTP/PG18 用例在第三步及试跑后核对任务列表仍为空。

本次修复通过 typecheck、lint、build、17 项离线浏览器回归和真实 HTTP/PG18 贯通测试；本地双线程完整适用 PG18 门禁 249 项通过。该预检的 native 程序使用修复源码，四项镜像恢复仍明确使用 RC2/`8788394`；需专用干净集群的两项角色/恢复测试由后续发布门禁另行执行，不计入这 249 项。
