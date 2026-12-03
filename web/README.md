# Vane 控制台前端

React + TypeScript + Tailwind CSS v4，由 Vite 输出一个 JS 和一个 CSS 文件，嵌入 `vane-server`。行为与 API 契约见 [架构 §7.5](../docs/architecture.md#75-管理-web-ui-与运维接口)。

## 样式约定

- 统一在 JSX 中写 Tailwind 工具类。`src/style.css` 仅存放 Tailwind 入口、`@theme`、浅深色变量和页面基础设置；不增加 `.card`、`.fields` 等全局组件皮肤，也不通过 `@apply` 复刻旧样式表。扫描来源显式限定为 `src/` 和入口 HTML，避免测试、文档或本机构建目录影响产物。
- 颜色用语义令牌：`bg-canvas`、`bg-surface`、`text-ink`、`text-muted`、`border-line`、`text-accent`，以及 `good/warn/danger/info` 状态色。主题切换通过变量完成，同一组件无需重复浅深色配色。品牌标记使用 `brand`。
- 重复控件优先使用 `components/ui` 的 `Button/ButtonLink`、`Input/Select/Textarea`、`Field/FieldGrid`、`Card`、`Badge`、`DataList`、`Progress`、`Tabs` 和 `Modal`。布局工具类写在拥有布局的组件内；重复结构有明确语义时再抽组件，不为空壳封装增加层级。
- `md` 为 700px，`lg` 为 1100px；先写移动端布局，再扩展桌面列数。长路径用 `min-w-0` 与 `wrap-anywhere`。键值对使用 `DataList`，每对键值属于同一个网格单元；长路径详情选 `layout="wide"`。
- 状态样式必须使用完整、静态可发现的类名映射；例如 `danger: "text-danger"`。禁止拼接 `"text-" + tone`，避免构建漏掉样式。颜色与状态映射保持单一事实源。
- 共享控件的 `className` 用于补充布局；需要改变控件颜色或尺寸时添加明确的变体，避免传入冲突工具类并依赖字符串顺序覆盖。
- 保持 CSP：禁止 React `style`、运行时 CSS-in-JS 或内联脚本；动态比例使用原生 `Progress`，不写内联宽度。二维码在本地画布绘制。

## 状态与模块

- `api/` 负责协议类型和请求，`hooks/` 负责查询、提交和草稿；`components/domain/` 放目录、授权、配额、运行详情等共享业务结构；页面编辑器放各自 `pages/accounts`、`pages/servers`、`pages/tasks` 目录。
- 自动刷新为 0 时停止数据周期查询。扫码流程与纯展示计时器独立；写操作仍刷新受影响资源。页面卸载和查询参数变化必须隔离旧响应。
- 写操作用 `useAsyncAction` 保证同步防重入和局部禁用；父页面 `usePageAction` 只负责刷新与反馈，不承担全局互斥。
- 数字字段以字符串草稿保存，提交时用 `lib/forms` 校验转换，避免清空即变 0。外部 ID、版本与聚合计数始终用字符串。
- 令牌只保存在内存。管理员 401 终止会话及确认弹窗；独立 Webhook 401 不触发管理员退登。

## 验证

```sh
npm ci --ignore-scripts
npm run typecheck
npm run lint
npm run build
npm test
```

Playwright 使用离线 Mock 和真实 CSP 响应头，覆盖功能、竞态、390px/1440px 浅深色布局；截图输出到已忽略的 `target/`。修改后重建并保留 `web/dist`。从仓库根执行 `docker build --target web .` 验证 Linux 构建；Rust 门禁遵循根目录 `AGENTS.md`。
