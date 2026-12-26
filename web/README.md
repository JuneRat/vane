# Vane 控制台前端

React、TypeScript、Tailwind CSS v4 和 Vite，产物嵌入 `vane-server`。页面入口见[使用指南](../docs/guide.md)，行为与接口见[功能契约](../docs/features.md)。

## 样式约定

- 登录页和侧栏共用 `VaneMark`。手机顶栏保持单行，底栏「更多」展开主导航。快捷命令与刷新按钮的点击区域至少为 36 × 36px。
- 主按钮和选中开关配对使用主色背景与前景，危险按钮白字搭配独立的 `danger-solid`。浅深色常用文字与底色组合由离线测试校验 4.5:1 对比度。键盘焦点保持可见。动效遵循系统的减少动态效果偏好。

- 统一在 JSX 中写 Tailwind 工具类。`src/style.css` 仅存放 Tailwind 入口、`@theme`、浅深色变量和页面基础设置。不增加 `.card`、`.fields` 等全局组件皮肤，也不通过 `@apply` 复刻旧样式表。扫描来源显式限定为 `src/` 和入口 HTML，避免测试、文档或本机构建目录影响产物。
- 颜色用语义令牌：`bg-canvas`、`bg-surface`、`bg-subtle`、`text-ink`、`text-secondary`、`text-muted`、`border-line`、`bg-primary-bg`/`text-primary-fg`、`text-accent`，以及 `good/warn/danger/info` 状态色与低透明 tint 变量。主题切换通过变量完成，同一组件无需重复浅深色配色。
- 重复控件优先使用 `components/ui` 的 `Alert/Skeleton`、`Popover/DropdownMenu`、`Button/ButtonLink`、`Input/Select/Textarea/Switch/HelpTip`、`Field/FieldGrid`、`Card`、`Badge`、`DataList`、`Progress`、`Tabs/SegmentedControl`、`Modal`、`Drawer`、`EmptyState`、`StickySaveBar` 和 `CommandPalette`。布局工具类写在拥有布局的组件内。
- `md` 为 768px，`lg` 为 1120px。先写移动端布局，再扩展桌面列数。长路径用 `min-w-0` 与 `wrap-anywhere`。键值对使用 `DataList`，每对键值属于同一个网格单元。长路径详情选 `layout="wide"`。
- 状态样式必须使用完整、静态可发现的类名映射。例如 `danger: "text-danger"`。禁止拼接 `"text-" + tone`，避免构建漏掉样式。颜色与状态映射保持单一事实源。
- 共享控件的 `className` 用于补充布局。需要改变控件颜色或尺寸时添加明确的变体，避免传入冲突工具类并依赖字符串顺序覆盖。
- 保持 CSP：禁止 React `style`、运行时 CSS-in-JS 或内联脚本。动态比例使用原生 `Progress`，不写内联宽度。二维码在本地画布绘制。

- 帮助说明用原生 Popover 与局部 CSS 锚点定位，支持轻触、键盘和 Esc 关闭。不支持锚点定位时在视口内居中。快捷搜索使用组合框和列表框，方向键滚动选项时焦点保留在输入框。

## 状态与模块

- `api/` 负责协议类型和请求，`lib/drivers.ts` 根据 `/api/v1/drivers` 和账号响应中的能力控制操作入口，未知驱动或缺失能力默认关闭对应入口，`hooks/` 负责查询、提交和草稿。`components/domain/` 放目录、授权、配额、运行详情等共享业务结构。页面按工作区归入 `pages/storage`、`pages/accounts`、`pages/downloads`、`pages/media`、`pages/servers`、`pages/settings`、`pages/tasks` 目录。
- 自动刷新为 0 时停止数据周期查询。扫码流程与纯展示计时器独立。写操作仍刷新受影响资源。页面卸载和查询参数变化必须隔离旧响应。
- 查询错误与快照均绑定请求路径。关闭查询或切换筛选后不显示旧路径的错误。运行记录、托管文件和删除审批的历史页暂停自动刷新，顶栏手动刷新仍可用。云下载的局部自动刷新同时受全局开关约束，周期取全局间隔与 15 秒中的较大值。
- 写操作用 `useAsyncAction` 保证同步防重入和局部禁用。父页面 `usePageAction` 只负责刷新与反馈，不承担全局互斥。
- `useDraftForm` 自动登记未保存草稿。独立于表单的输入（例如媒体服务器 API Key）通过 `useUnsavedChanges` 登记。切换路由、页签、返回/前进和主动退出前确认丢弃，关闭/刷新浏览器使用原生离开提示。401 仍立即终止会话。保存成功后 `reset()` 同步解除守卫，再执行后续跳转。
- 离开确认期间的浏览器前进/后退不会改变待确认的目的页。确认结束后从实际历史位置恢复。仅对当前会话、当前序列标记可信的历史项计算步差。未标记项（如登录前的历史）或恢复事件缺失时原位恢复 URL 并重建序列，不猜测方向、不永久占用跳转锁。同 URL 历史项也通过 `popstate` 跟踪。
- 媒体服务器存在草稿时，须先保存再测试连接/读取媒体库。监听端口采用文本草稿与数字键盘提示，保留非法输入供修正，非空时必须通过 1–65535 整数校验。媒体库绑定响应顶栏刷新并保留未保存选择，读取库按服务器独立防重入，不刷新无关父资源。
- 任务媒体页按实例展示[持久刷新状态](../docs/features.md#媒体刷新与预热)，区分当前等待和最近结果，保留退避期限及阻塞原因。已受理不表示发现完成，未知结果仅提供核对入口。刷新状态历史分页暂停自动查询，任务切换隔离旧响应和错误。保存绑定后更新状态，状态读取不覆盖绑定草稿。
- 数字字段以字符串草稿保存，提交时用 `lib/forms` 校验转换，避免清空即变 0。外部 ID、版本与聚合计数始终用字符串。
- NAS 初始化后使用管理密码，令牌部署用 Admin Token 交换浏览器会话，不持久化令牌。HttpOnly Cookie 支持刷新恢复，CSRF nonce 仅在页面内存。写请求附 nonce，独立 Webhook 请求不发送 Cookie。主动退出先确认草稿并撤销后端会话，失败保留页面并提示重试。401 终止会话及确认弹窗。其他标签页同步注销，新登录替换旧会话。服务端有效期、轮换与代理边界见 [浏览器会话](../docs/features.md#管理会话)。

## 验证

```sh
npm ci --ignore-scripts
npm run typecheck
npm run lint
npm run build
npm test
```

Playwright 使用离线 Mock 和真实 CSP 响应头，覆盖功能、竞态、390px/1440px 浅深色布局。截图输出到已忽略的 `target/`。修改后重建并保留 `web/dist`。从仓库根执行 `docker build --target web .` 验证 Linux 构建。Rust 门禁遵循根目录 `AGENTS.md`。

### 控制台重构回归基线

在 `web/` 构建后运行 `npm test`。离线用例见 [console.test.mjs](tests/console.test.mjs)，截图写入 `target/web-console-review/`，按「路由-宽度-主题」命名。比较不同阶段时，先把前一版截图复制到独立目录。截图供人工核对，自动断言覆盖页面横向溢出、脚本报错与 CSP 违规。

| 走查 | 需要保持的行为 |
| --- | --- |
| 首次配置与导航 | `tasks/new` 编辑后取消离开保留绑定草稿。账号详情后退恢复来源，旧播放链接保留筛选范围 |
| 网盘与整理 | 0.7.0 点击网盘立即列举根目录。重构后进入、刷新、返回账号卡片均不列举，点「文件管理」才列举一次。计数针对浏览器发出的目录 API，不能推断真实驱动重试次数。整理预览不写网盘 |
| 冲突与播放 | `activity/files` 的冲突行只在明确重试时提交文件身份与版本。`media/diagnostics` 保留播放排查入口，不能将自检当成客户端播放 |
| 刷新与会话 | 前台空闲两分钟暂停常规刷新，活跃任务继续更新，隐藏时停止轮询。另一标签登录后恢复会话，退出时两页均返回登录 |

## 真实后端贯通回归

浏览器连接真实 Vane、临时 PostgreSQL 18 和文件系统，覆盖入库、授权播放和无权拒绝。115、Emby 和 CDN 使用回环协议夹具，验证 HTTP 跳转与 UA，不覆盖真实解码和 NAS 环境。

需要 Cargo、Node.js 24、已安装的 Playwright Chromium，以及带 `CREATEDB` 权限的 PostgreSQL 18 测试身份。提供的是专用测试 PG 连接，夹具为每次运行创建 `vane_browser_<UUID>` 数据库，只在新库中迁移和写入，不迁移提供的基础库。成功、测试失败或常规超时后先停止 Vane 监听器及后台工作，再 `DROP DATABASE ... WITH (FORCE)`，并清理临时目录。

从 `web/` 执行：

```sh
npm ci --ignore-scripts
npx playwright-core install --only-shell chromium
npm run build
VANE_TEST_DATABASE_URL='postgres://vane:fixture-password@127.0.0.1:5432/vane' npm run test:e2e
```

连接串示例使用虚构测试密码，应替换为临时 PG 的连接。Linux 安装浏览器时加 `--with-deps` 安装系统库。`PLAYWRIGHT_CHANNEL` 可选择已安装的 Chromium 通道，`VANE_TEST_NODE` 可指定 Node 可执行文件。编译默认限制为 2 个并发任务，避免编译与浏览器争用资源。

也可从仓库根直接执行：

```sh
CARGO_BUILD_JOBS=2 cargo test -p vane-server --test browser_e2e -- --ignored --nocapture
```

此命令同样需要 `VANE_TEST_DATABASE_URL`。显式执行缺少 PG、CREATEDB、Node 或 Chromium 时会失败并说明前置条件，不把未执行算作通过。Rust 用例标记 `#[ignore]`，默认 `cargo test --workspace` 无需 PG/Node/浏览器。JS 文件不匹配 `*.test.mjs`，默认 `npm test` 继续执行离线浏览器回归。

CI 的 PostgreSQL 集成作业使用临时 `postgres:18-alpine` service，安装 Node/Chromium 后通过既有 `cargo test --workspace -- --ignored` 执行该用例。离线前端作业仍验证源码构建与已提交 `web/dist` 一致。
