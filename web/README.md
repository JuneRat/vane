# Vane 控制台前端

React + TypeScript + Tailwind CSS v4，由 Vite 输出一个 JS 和一个 CSS 文件，嵌入 `vane-server`。行为与 API 契约见 [架构 §7.5](../docs/reference/architecture-baseline.md#75-管理-web-ui-与运维接口)。

## 控制台入口

- 主导航按[三组八项](../docs/usability-roadmap.md#导航与术语)分组。原 `#/tasks` 展示同步目录，媒体服务器仍在连接管理。播放监控、链路自检、播放规则保留旧链接。系统设置默认进入 NAS 地址。
- 首页引导只推荐一个下一步。同一个启用任务已有入库记录且关联有效账号和启用的媒体服务器后，其他新任务不会重新触发引导。实际发现与客户端播放需另验。恢复保护期间优先展示恢复操作。
- 首页、新建任务、云下载和收件箱整理缺少账号时可直接打开添加账号窗口，在其中配置 App ID。授权完成或关闭窗口后返回对应页面。从任务媒体页添加服务器后回到该任务，仍需确认并保存绑定。
- 首页显示一项运行且任务摘要能定位唯一运行时，「查看进度」直接打开运行详情，其他情况进入运行历史。
- 账号详情使用 `#/storage/sources/<id>`，授权与设置通过 `?tab=auth`、`?tab=settings` 定位。跳转仍走统一草稿保护。
- 运行详情按任务跳转至冲突文件和删除审批。异常中止时可打开全局服务告警，显示所有节点的 WARN 及以上服务日志。执行统计、文件指纹和日志字段可按需展开。
- 首页按类别展示待处理事项，缺少明细时显示汇总入口。近期运行出现异常中止时，可直接打开按状态筛选的运行历史。点击可用任务的入库运行可查看原请求和扫描结果，其他运行保留独立详情。请求编号和目录 ID 在技术详情中查看。播放统计和配额分别在播放诊断和账号详情中查看。
- 任务根目录和整理目录通过网盘浏览器选择，路径与字符串 ID 一同保存。切换账号时任务回到网盘根目录，整理规则清空目录选择。恢复审核仍需人工核对身份。
- 新建任务在同一页选择目录、填写本地输出路径和确认媒体库。选择子目录自动建议任务名，保留手填名称。仅有一台服务器且已启用时默认选中，可取消或指定媒体库。同步计划、过滤和预热收起时仍按显示的配置生效。
- 任务同步页直接展示待核对事件和操作，累计统计及文件标识按需展开。系统设置仅列出有工作或暂停接收任务的后台队列，代理节点列表在有数据时显示。
- 整理规则提供常用 MiB 大小与精确字节输入。已有非预设大小保留原值。展开命名验收或样本测试可调整方案、试跑草稿。

## 样式约定

- 登录页和侧栏共用 `VaneMark`。手机顶栏保持单行，菜单、快捷命令与刷新按钮的点击区域至少为 36 × 36px。
- 主按钮和选中开关配对使用主色背景与前景，键盘焦点保持可见。动效遵循系统的减少动态效果偏好。

- 统一在 JSX 中写 Tailwind 工具类。`src/style.css` 仅存放 Tailwind 入口、`@theme`、浅深色变量和页面基础设置；不增加 `.card`、`.fields` 等全局组件皮肤，也不通过 `@apply` 复刻旧样式表。扫描来源显式限定为 `src/` 和入口 HTML，避免测试、文档或本机构建目录影响产物。
- 颜色用语义令牌：`bg-canvas`、`bg-surface`、`bg-subtle`、`text-ink`、`text-secondary`、`text-muted`、`border-line`、`bg-primary-bg`/`text-primary-fg`、`text-accent`，以及 `good/warn/danger/info` 状态色与低透明 tint 变量。主题切换通过变量完成，同一组件无需重复浅深色配色。
- 重复控件优先使用 `components/ui` 的 `Button/ButtonLink`、`Input/Select/Textarea/Switch/HelpTip`、`Field/FieldGrid`、`Card`、`Badge`、`DataList`、`Progress`、`Tabs/SegmentedControl`、`Modal`、`Drawer`、`EmptyState`、`StickySaveBar` 和 `CommandPalette`。布局工具类写在拥有布局的组件内。
- `md` 为 768px，`lg` 为 1120px；先写移动端布局，再扩展桌面列数。长路径用 `min-w-0` 与 `wrap-anywhere`。键值对使用 `DataList`，每对键值属于同一个网格单元；长路径详情选 `layout="wide"`。
- 状态样式必须使用完整、静态可发现的类名映射；例如 `danger: "text-danger"`。禁止拼接 `"text-" + tone`，避免构建漏掉样式。颜色与状态映射保持单一事实源。
- 共享控件的 `className` 用于补充布局；需要改变控件颜色或尺寸时添加明确的变体，避免传入冲突工具类并依赖字符串顺序覆盖。
- 保持 CSP：禁止 React `style`、运行时 CSS-in-JS 或内联脚本；动态比例使用原生 `Progress`，不写内联宽度。二维码在本地画布绘制。

## 状态与模块

- `api/` 负责协议类型和请求，`lib/drivers.ts` 描述存储驱动能力元数据，`hooks/` 负责查询、提交和草稿；`components/domain/` 放目录、授权、配额、运行详情等共享业务结构；页面按工作区归入 `pages/storage`、`pages/accounts`、`pages/downloads`、`pages/media`、`pages/servers`、`pages/settings`、`pages/tasks` 目录。
- 自动刷新为 0 时停止数据周期查询。扫码流程与纯展示计时器独立；写操作仍刷新受影响资源。页面卸载和查询参数变化必须隔离旧响应。
- 查询错误与快照均绑定请求路径；关闭查询或切换筛选后不显示旧路径的错误。运行记录、托管文件和删除审批的历史页暂停自动刷新，顶栏手动刷新仍可用。云下载的局部自动刷新同时受全局开关约束，周期取全局间隔与 15 秒中的较大值。
- 写操作用 `useAsyncAction` 保证同步防重入和局部禁用；父页面 `usePageAction` 只负责刷新与反馈，不承担全局互斥。
- `useDraftForm` 自动登记未保存草稿；独立于表单的输入（例如媒体服务器 API Key）通过 `useUnsavedChanges` 登记。切换路由、页签、返回/前进和主动退出前确认丢弃，关闭/刷新浏览器使用原生离开提示；401 仍立即终止会话。保存成功后 `reset()` 同步解除守卫，再执行后续跳转。
- 离开确认期间的浏览器前进/后退不会改变待确认的目的页。确认结束后从实际历史位置恢复；仅对当前会话、当前序列标记可信的历史项计算步差。未标记项（如登录前的历史）或恢复事件缺失时原位恢复 URL 并重建序列，不猜测方向、不永久占用跳转锁；同 URL 历史项也通过 `popstate` 跟踪。
- 媒体服务器存在草稿时，须先保存再测试连接/读取媒体库；监听端口采用文本草稿与数字键盘提示，保留非法输入供修正，非空时必须通过 1–65535 整数校验。媒体库绑定响应顶栏刷新并保留未保存选择，读取库按服务器独立防重入，不刷新无关父资源。
- 任务媒体页按实例展示[持久刷新状态](../docs/media-integration.md#控制台刷新状态与处理入口)，区分当前等待和最近结果，保留退避期限及阻塞原因。已受理不表示发现完成，未知结果仅提供核对入口。刷新状态历史分页暂停自动查询，任务切换隔离旧响应和错误；保存绑定后更新状态，状态读取不覆盖绑定草稿。
- 数字字段以字符串草稿保存，提交时用 `lib/forms` 校验转换，避免清空即变 0。外部 ID、版本与聚合计数始终用字符串。
- 登录仅用 Admin Token 交换浏览器会话，不持久化令牌。HttpOnly Cookie 支持刷新恢复，CSRF nonce 仅在页面内存；写请求附 nonce，独立 Webhook 请求不发送 Cookie。主动退出先确认草稿并撤销后端会话，失败保留页面并提示重试；401 终止会话及确认弹窗。其他标签页同步注销，新登录替换旧会话。服务端有效期、轮换与代理边界见 [浏览器会话](../docs/browser-sessions.md)。

## 验证

```sh
npm ci --ignore-scripts
npm run typecheck
npm run lint
npm run build
npm test
```

Playwright 使用离线 Mock 和真实 CSP 响应头，覆盖功能、竞态、390px/1440px 浅深色布局；截图输出到已忽略的 `target/`。修改后重建并保留 `web/dist`。从仓库根执行 `docker build --target web .` 验证 Linux 构建；Rust 门禁遵循根目录 `AGENTS.md`。

`npm run test:e2e` 另行运行浏览器连接真实 Vane 后端和临时 PG18 的入库、授权播放及无权拒绝流程。需提供带 CREATEDB 权限的 `VANE_TEST_DATABASE_URL`；后端/数据库由 ignored Rust 夹具启动和清理，只有外部 115/Emby/CDN 使用协议 Mock。前置条件、命令与真机覆盖边界见 [贯通回归](../docs/browser-e2e.md)。

## 当前开发迁移（2026-12-12）

控制台只解析 overview/tasks/storage/media/activity/settings 当前 workspace 路由，旧 accounts/downloads/servers/playback/runs/files/approvals/logs/operations 路由别名已删除，内部跳转与回归使用当前路径。托管文件详情不再展示旧 missing_scans 字段；缺失资格来自 library 当前观察模型。
