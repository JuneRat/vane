# 本地意向恢复的独立管理入口

2026-12-10，接续根身份修复 `0dd482f` 与候选证据 `e9dbb1b`。本子批修复整体恢复核验失败时本地意向面板被隐藏的问题；前端、真实 HTTP/隔离 PostgreSQL 浏览器、新候选实际 Compose/前端资产及完整恢复矩阵验证全部通过；真实实例仍未切换。

## 问题与行为

整体 recovery 先核验凭据 catalogue 和内存结算；该阶段可返回 409，独立本地意向 API 仍能在 held 代次内受检读取。旧控制台仅在整体 review 成功返回且 local_intents 阻断大于零时显示文件面板，造成已有允许动作无法从控制台进入。

面板现在与凭据面板一样由 held 代次装配，不依赖整体核验结果；查询仍限定 WRITING/MOVING、20 项分页，逐条动作继续使用后端返回的允许集合、代次和摘要。代次变化重建面板，旧返回代次不能显示动作。取消确认零提交，处置后刷新列表、清除整体旧摘要，其他阻断仍独立保护。

本批只修改两个前端组件、配套编译资产、浏览器回归和文档；无 Rust、Cargo、SQL、迁移、API 或文件效果变化。前代 0dd482f 固定候选保留其已完成范围；本增量已从下面的干净提交另行固定新镜像，旧证据保持原批次。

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

结果 `/tmp/vane-local-intent-management-results.json`，日志前缀 `/tmp/vane-local-intent-management-`。初次完整真实后端测试已通过，但汇总脚本误要求 `# pass 1` 输出；单独复验真实进程退出 0、Rust 1 项与浏览器 5 项再次通过，检查器又将 tuple 与 list 直接比较，造成汇总假失败。已按真实退出码、标准化结果和源码指纹纠正，原汇总 97 分别保留于 `e2e_harness_initial/e2e_harness_recheck`，两轮日志均保留；最终判定依据复验真实退出码与标准化结果。最终成功日志 `/tmp/vane-local-intent-management-e2e-recheck.log`。

## 已固定管理增量候选

原子提交 `78518ebeeac444e5a4994a16e984fbd919f3c719`，干净 `git archive` 目录 `/tmp/vane-local-management-candidate-1fu7g9hb/checkout`，归档 SHA256 `23176caf8094bc0227d85d18224ebd9a297ba49e7a8b96921f054b6b797b4f2b`。arm64 镜像 ID `sha256:5a321bc0635bbdc03ed079506c3fd0f79765c810b1eb386a184e9b512228e9b6`，标签 `vane:recovery-local-management-78518ebeeac4`，版本 `vane 0.4.0-rc.8 (78518ebeeac444e5a4994a16e984fbd919f3c719)`，OCI revision 与完整 SHA 一致；生产构建不启用 test-hooks。构建 213.39 秒，日志 `/tmp/vane-local-management-candidate-build.log`，结果 `/tmp/vane-local-management-candidate-image.json`。

新固定 ID 的实际 Compose 运行身份/卷恢复 1 项通过、未跳过，额外通过内部 PostgreSQL 容器的 HTTP 客户端读取候选实际服务的 `/assets/app.js`。返回 597263 字节，SHA256 `3a9f8c1b106c77de8f0903ce277fc740fa90859bb568f8bc431335e6cc42bfe1` 与已通过 37 项回归的提交资产完全一致；资产核对使用实际服务返回的完整字节。运行验证 20.88 秒，日志 `/tmp/vane-local-management-candidate-runtime.log`，结果 `/tmp/vane-local-management-candidate-runtime-results.json`。测试网络无 egress、未发布端口，账户/媒体均为独立 fixture。

已逐路径核对相对 `0dd482f892d4e1042ce377a5e2da1f6040539a75` 的 crates/Cargo/部署脚本零差异；本增量只改变前端及编译资产。657 项完整 Rust 门禁保留其[根身份基线证据](recovery-root-identity-2026-12-10.md)。下面另对当前固定镜像 ID 执行完整恢复矩阵，历史镜像结果仍保留原批次。

## 当前镜像的完整恢复复验

全部命令固定使用上述 `sha256:5a321bc0…` 镜像及完整源码 revision；`CARGO_BUILD_JOBS=2`、`--locked --offline` 串行执行。备份组使用隔离 Compose 项目；凭据/媒体组通过 `vane-redesign58-01a25647` 在每个场景创建独立 UUID 数据库和文件目录。生产源码指纹在三组前后均为 `f61533dce16cc8b7690c4e0a7703f6365c5743536ec9f7bcb643f98f77ff186e`；候选提交之后只存在文档差异。

| 检查 | 当前镜像的实际结果 | 耗时 |
| --- | --- | --- |
| `backup_drill -- --ignored --test-threads=1 --nocapture` | 4 项通过、0 失败/忽略；0005、0013、0016、0018、0022、0033 → 最新 schema 和重启的六个标记全部通过 | 391.02 秒 |
| `pg_admin paired_backup_three_key_modes -- --ignored --test-threads=1 --nocapture` | 1 项集成包装、file/env/passphrase × Prepared/Partial/Full/Completed 共 12 场景通过 | 376.08 秒 |
| `pg_admin paired_media_three_key_modes -- --ignored --test-threads=1 --nocapture` | 1 项集成包装、file/env/passphrase 共 3 个联合恢复场景通过 | 87.17 秒 |

三组真实进程退出码均为 0；结果另外校验准确通过数量和场景标记，不把零用例或汇总脚本结果当作执行成功。日志 `/tmp/vane-current-candidate-final-{backup,credentials,media}.log`，结果 `/tmp/vane-current-candidate-final-results.json`，执行脚本 `/tmp/vane-current-candidate-final-restore.py`。

当前镜像实际覆盖旧 schema 只读核验与升级、未知整理/journal/审计/原同步运行保留、真实 pg_dump/pg_restore、三密钥配套数据盘、原准备与短前缀/完整尝试及历史终态接续、新 restore-id 与 fresh 同身份授权。媒体组实际重建原配置路径下的根与文件对象，拒绝旧摘要，处置本地意向后重启核验；凭据与本地意向各自阻断，明确整体开放后单跳 302 通过。原业务逐值和原文件字节保持；受限 Compose/卷恢复与完整前端资产证据见上一节。当前候选与[真实切换方案](../prototype-delivery.md)同步。

所有浏览器、数据库、文件和 Docker 对象均为独立测试范围，外部网盘响应为 Mock。真实实例、网盘写入、Missing 协议和性能/NAS 保持原边界。
