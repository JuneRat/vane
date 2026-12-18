# Vane 同类产品对比与功能建议（2026-12-05）

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

本报告是调研与选题建议，不代表已确认的新阶段范围，也不替代 [0.4 任务核对](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/history/planning/roadmap-0.4.md)。调研对象为自托管网盘 STRM 入库、Emby/Jellyfin 302 代理及相邻媒体自动化产品。

2026-12-06 实现补充：[日常策略设置](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/admin-policies.md) 和 [可撤销浏览器会话](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/browser-sessions.md) 已进入开发线。下表保留 12 月 5 日的调研快照，不再将“设置只有 App ID”和“刷新必须重新输入令牌”作为当前缺口；对应接口、应用状态及验证边界以实现文档为准。

结论：Vane 的主要链路与安全恢复机制已较完整。当前缺口集中在真实环境验证、部署与日常配置门槛、规则和执行结果的可解释性，以及按需求扩展生态。优先刷新发布候选并完成真机闭环，同时推进预构建镜像发布；随后推进运维配置、会话体验、原生联动与规则预览。播放失败诊断已完成，不再重复立项。

## 1. 调研口径与可信度

- 本地快照：2026-12-05，亚洲/上海时区；代码核对基线 `2b23eb4`，核对开始时工作树干净，版本为 `0.4.0-dev`。替代上一轮 `f2a5920` 的本地完成状态。
- 版本分层：`v0.3.0` 已封板，尚无正式 `v0.4.0`。已记录的干净候选仍来自 `43a622f`，升级演练只到迁移 `0014`；当前源码已有 `0015–0017` 及后续生产改动。必须重建新候选并重做适用的升级/恢复与真机验证，旧镜像结果不能覆盖当前 HEAD。依据：[候选来源](<../acceptance/acceptance-0.4-candidate.md>)、[迁移目录](<../../../crates/vane-db/migrations>)、[0.4 任务核对](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/history/planning/roadmap-0.4.md)。
- 2026-12-04～05 已提交脱敏访问日志、Web 日志、近期播放失败诊断、115 全局 App ID 与账号资料/云下载配额、云下载任务管理、一次扫码双凭据和控制台引导。实现完成、离线回归、真实协议验证、候选镜像验收、正式发布分别记录，不互相替代。
- 外部资料首次调研于 2026-12-04；2026-12-05 通过官方页面复核 SmartStrm 更新日志/Webhook、TgtoDrive 首页、P115StrmHelper 作者仓、MoviePilot 发行页、MediaWarp README、embyExternalUrl/OpenList 最新发行入口、CloudDrive2 下载页及 Jellyfin 最新发行入口，补充 OpenList 115 授权文档。未逐条重查的 issue 状态与提交分析仍按 12 月 4 日的历史记录理解，不声称竞品全部版本已重新验收。
- 外部能力以官方 README、文档、发布说明和公开 issue 为证据；未安装各竞品进行同环境性能、安全性或客户端实测。文档宣称支持不等于完成了同条件验证。
- “高频”采用多个来源反复出现的场景信号，不是活跃用户统计。单个 issue、搜索命中数、Star 数均不能证明需求频率或市场份额。
- 闭源产品只比较其公开能力与使用边界。旧问题已关闭或进入修复版本时，仅作为需求信号，不把它写成当前版本仍有缺陷。

## 2. Vane 已有能力：避免重复立项

| 能力域 | 当前开发线已有能力 | 需要保留的边界 |
| --- | --- | --- |
| 入库与更新 | 115 OpenAPI、目录范围 FULL、增量、事件提示、Webhook 定向入库，字幕/NFO/图片下载及过滤策略 | 事件不是完整无遗漏日志；增量/事件不自动执行删除；不做 TMDB 刮削 |
| 文件保护 | 原子落盘、非覆盖移动、强指纹纳管、缺失复核、删除预算与审批、断点恢复 | 不覆盖或删除非 Vane 托管内容 |
| 播放 | Emby/Jellyfin、多实例、实例范围与用户权限双层鉴权、单跳 302、UA 绑定取链、转码透明回源 | HLS/转码由媒体服务器处理；不实现视频中转/转码 |
| 网络与治理 | 客户端/UA、真实用户与 CIDR 分流，受限直链域名改写，配额/熔断，单 core + 多 proxy | 改写域名不能保证解除跨出口 403；内部 resolver 不作为公共播放接口 |
| 预热与运维 | 定时/手动/新入库定向 MediaInfo 预热、多渠道告警、Prometheus、在线备份与隔离恢复、CLI | Vane 自身不写 NFO；上游启用 NFO Saver 仍可能改写 NFO |
| 管理与修复 | 目录选择、媒体连接测试与库发现、部署自检、同步进度和失败项、托管文件详情、1–100 项安全定点修复 | 自检由 core 发出，只验证到有效 302；不代表实际播放器访问 CDN 成功 |
| 播放诊断与控制台引导 | 脱敏服务/播放日志、按节点/实例/任务/阶段筛选的近期失败面板、日志/自检/文件管理跳转；初始化清单与首次扫描引导 | 失败视图复用有界内存缓存，重启清空；无法观测 302 后的 CDN 失败。页面引导不等于真机部署已通过 |
| 115 授权与云下载 | 全局 App ID、账号资料与云下载配额、一次扫码获取独立 OAuth/Cookie、云下载任务添加/列表/删除记录/清理 | 仍需有效且获批的 App ID；双凭据完整串联待手机实测。云下载列表/配额已有真实只读记录，写操作仅 Mock 验证；删除任务不删网盘文件 |

主要依据：[架构与播放契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#3-多-emby--jellyfin-隔离用户鉴权与-302-反向代理)、[日常使用增强](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/operations-p1.md)、[部署自检](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#77-部署自检与运行详情封板后补充2026-12-03)、[定点修复](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#78-托管文件管理与定点修复封板后补充2026-12-03)、[备份恢复](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/database-baseline.md#61-compose-在线备份与隔离恢复演练)。

新增能力依据：[播放失败诊断](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/playback-diagnostics.md)、[日志与保留边界](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/operations-p2.md)、[115 设置与配额](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/open115-account-settings.md)、[双凭据授权](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/open115-single-scan-auth.md)、[云下载任务与实测范围](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/open115-offline-tasks.md)、[控制台引导及 82 项浏览器回归记录](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/history/validation/console-refactor.md#ui-复查收尾2026-12-05)。这些是既有记录，本次文档核对没有重新运行上述测试。

当前较明确的工程特点是文件保护、权限隔离、配额与故障恢复。没有覆盖竞品实现的同条件安全审计，不能据此断言“安全领先多数工具”；也没有同环境基准证明 Vane 比竞品更快、更慢或更省内存。Rust 技术选型和扫描算法都不能替代 NAS 性能实测。

### 当前缺口与证据边界

| 层面 | `2b23eb4` 可确认的缺口 | 应避免的过度结论 |
| --- | --- | --- |
| 验证闭环 | 五类客户端、Intel NAS 长稳/目标规模、跨出口 403、双凭据手机串联待测；Jellyfin 已记录实测基线为 10.10.7 | 已有 Emby/Jellyfin 容器和部分真实 115 协议验证，不能把全部验证说成空白；Mock 也不能填写真机通过 |
| 开箱部署 | 12 月 5 日新增 [Images](<../../../.github/workflows/images.yml>) 工作流与 [免源码安装包](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/deploy-images.md)，发布状态和实际 digest 见候选验收；尚不据此宣布正式版或 NAS 通过 | [Compose](<../../../docker-compose.yml>) 的 `migrate` 是成功后退出的一次性任务，不是第三个常驻服务；简化安装不必撤销 PG 18 和运行/维护身份隔离 |
| 配置与登录 | [全局设置](<../../../web/src/pages/SettingsPage.tsx>) 仅有 App ID；通知、播放规则、直链改写和历史保留仍在静态配置；[登录](<../../../web/src/pages/LoginPage.tsx>) 令牌仅存页面内存 | 这些后端能力已存在，增量是管理体验和配置契约；持久登录不能直接等同于把裸 Admin Token 写入浏览器存储 |
| 上游联动 | [标准 Webhook](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/ecosystem-triggers.md) 已有独立密钥、任务锁、限速和 `202 + run_id`；未提供指定版本原生载荷、跨请求幂等键和接入方受限回执 | 现有 EVENT 合并、刷库防抖与任务互斥不等于 Webhook 已有防抖/幂等；查询运行仍需管理凭据 |
| 可解释性与迁移 | 有名称过滤、单文件检查与修复；缺规则样例试跑、只读执行计划、四层统一差异报告及第三方 STRM 导入预览 | 轻量规则解释与读取远端事实的 Dry-Run 成本不同；第三方 STRM 不满足现有强指纹纳管条件时不能直接接管 |
| 大库与播放细节 | FULL 扫描（原路径 `crates/vane-sync/src/pipeline.rs`） 为有界逐目录 BFS；未见目录树导入加速、代理图片/字幕缓存、媒体源优选或外部播放器入口；分卷/复杂字幕缺实测 | 同步下载元数据不等于代理缓存；有多个 MediaSource 的精确选择不等于排序优选。首次入库比竞品慢多少尚无对照数据 |
| 生态覆盖 | [驱动](<../../../crates/vane-drivers/src/lib.rs>) 仅 `open115`；媒体服务为 Emby/Jellyfin，没有飞牛影视适配 | fnOS 部署指南不等于支持飞牛影视；OpenList 可作为候选，但不能预先承诺所有存储都符合单跳直链与现有身份模型 |

## 3. 同类产品对比

以下版本号保留 2026-12-04 的官方可见发布快照；本次复核的页面见 §1 和来源索引。不保证镜像 `latest`、默认分支和文档站完全同步，也不把功能清单视为同条件实测结果。

| 产品 / 类型 | 公开能力与近期重点 | 对 Vane 的启示 |
| --- | --- | --- |
| **MediaWarp**，播放代理竞品；稳定版 `v0.2.5`（2026-09-29） | Emby/Jellyfin/飞牛前置代理、HTTPStrm/AlistStrm 302、客户端过滤、图片/字幕缓存及外部播放器入口；作者推荐搭配 AutoFilm。AlistStrm 有可达性和转码限制；Jellyfin 12 鉴权修复进入 9 月 30 日的预发布，不能算入此前稳定版。[S19][s19] [S20][s20] [S21][s21] | 播放适配更聚焦，Vane 则同时承接 115 入库、文件保护与配额治理。值得参考客户端/协议适配，不能仅以“支持 Jellyfin”判断所有版本均兼容。 |
| **embyExternalUrl / emby2Alist**，播放代理竞品；可见 Release `v0.4.8`（2025-02-24） | nginx+njs、Alist/STRM 路径映射、按 UA/用户/IP 分流、缓存与回退；历史发布已有多版本媒体源排序。FAQ 详细记录字幕、外部播放器、网络和路径映射边界。[S23][s23] [S24][s24] | 可参考具体路由和协议经验。其可见 Release 距调研日较久，不能当成 2026 年所有客户端的兼容保证；Vane 已有分流，不应重复列项。 |
| **SmartStrm**，直接竞品；官方可见 `v0.5.1`（2026-10-26） | 多网盘 STRM、增量/同步、元数据同步；Pro 302 代理支持 Emby/Jellyfin/飞牛影视等；QAS、CloudSaver、MoviePilot、CD2 原生联动；存储浏览、插件、URL 预览和任务工具。0.5.1 补统一超时、保留字幕/海报后缀的截断和触发防抖。[S1][s1] [S2][s2] [S3][s3] [S18][s18] | 最值得借鉴的是接入便利性、规则可解释性和客户端持续适配。Vane 已有预热、过滤、任务互斥等基础，不应重复建设。SmartStrm 官方声明闭源，302 为 Pro 能力。 |
| **TgtoDrive**，直接/扩展竞品；官方发布页可见 `v8.8.25`（2026-10-20） | 115/123/光鸭等转存、盘内影视音乐整理、STRM、元数据同步、Emby/飞牛反代、库存与多版本管理、插件和 OpenAPI。近期公开反馈涉及异常文件名、同名路径冲突、失败重试堆积。[S4][s4] [S5][s5] [S6][s6] | 代表“一站式”产品方向。适合借鉴库存差异展示、操作预览和结果回执；其刮削、转存、音乐整理不必纳入 Vane 核心。公开 issue 自报 8.9.x，与可见发布版本不同，不能混称同一已验证版本。 |
| **MoviePilot + 相关存储/STRM 插件**，上游生态；主程序 `v3.3.0` | 主程序面向订阅、下载、整理与媒体自动化；3.3.0 发布包含多实例存储、个人 MCP API 密钥、用户媒体账号绑定、跨 302 保持 UA 等。具体 115/STRM 行为取决于插件与版本。[S7][s7] | 更适合成为 Vane 的上游。应提供经过版本验证的整理完成载荷、路径映射与结果查询，不应仅写“支持 MoviePilot”而省略具体插件和版本。 |
| **P115StrmHelper（MoviePilot 115 STRM 助手）**，直接插件竞品 | 作者仓有 V2/V3 的 STRM 助手，115 存储和 Emby 302 则是另列插件。2026-11-24～25 的已合并提交涉及缺失目录节点后的缓存恢复/重试、不完整扫描可见性、字幕归属与删除复核；这些是提交事实，没有核定成某个 Release 版本。[S25][s25] [S26][s26] [S27][s27] | 说明字幕/元数据一致性、扫描恢复仍在持续改进。Vane 的价值是独立部署与自身一致性模型；需持续验证更新/删除结果，不能把宿主与所有插件能力合并比较。 |
| **OpenList**，相邻竞品；`v4.2.10`（2026-11-19） | 多存储、文件管理、WebDAV、直链与代理；已扩展媒体库扫描、季集组织、导入导出和 Emby 兼容，不再仅是文件列表。4.2.10 继续补媒体扫描及错误列举/令牌持久化等边界。[S8][s8] [S9][s9] [S10][s10] | 多网盘和自带媒体库是行业覆盖热点。Vane 当前仅 115，可先把现有链路做稳；后续驱动需按真实需求单独确认，不因此引入挂载或自建媒体库。 |
| **CloudDrive2**，相邻商业产品；Core `v1.2.1`（2026-11-28） | 多网盘、挂载、WebDAV、备份、事件通知、Emby/Jellyfin 伴侣插件。1.2.0 加入独立媒体服务器、网页播放器和服务器后台 AI 字幕；具体媒体功能有会员要求。1.2.1 增强外网反代和媒体库同步。[S11][s11] [S12][s12] | 竞争正在向跨端媒体体验扩展。可借鉴定向刷库、路径身份匹配、配置引导和可解释错误；其挂载、解码器、AI 字幕引擎属于更大的产品范围。 |

## 4. 哪些需求有反复出现的证据

| 用户场景 | 证据与状态 | 判断 |
| --- | --- | --- |
| 内网能播，外网或某播放器不行；媒体服务升级后失效 | SmartStrm FAQ、Infuse 外网反馈 #153、Jellyfin 12 反馈 #144；MoviePilot 3.3.0 继续修跨 302 的 UA；MediaWarp #121 已合并鉴权方式适配。#153 的内部 URL 根因仍为维护者推测；#144 已关闭。[S2][s2] [S7][s7] [S13][s13] [S14][s14] [S22][s22] | **强场景信号**：兼容矩阵、真实网络验证和失败定位应长期维护。不能把另一产品的问题直接判定成 Vane 的缺陷。 |
| 转存/整理后立即入库，重复通知不重复执行 | SmartStrm 提供多种原生联动与延迟/防抖；TgtoDrive 将转存、STRM、刷库串联；CD2 插件提供定向更新。[S3][s3] [S4][s4] [S12][s12] | **强场景信号**：Vane 已有接收链路，值得补具体载荷适配、幂等与受限回执。 |
| 扫描卡住、单文件异常拖累整轮、失败被误当作不存在 | SmartStrm #152 已关闭，0.5.1 增加超时；TgtoDrive #191 报异常文件名/冲突影响整轮；OpenList 4.2.10 修复列举失败被当成缺失等情况。[S5][s5] [S9][s9] [S15][s15] | **强场景信号**：Vane 已有超时、恢复和删除保护；增量价值在故障汇总、差异可视化和安全处置入口。 |
| 不确定规则会影响哪些文件，配置结果难验证 | SmartStrm 有 STRM URL 预览和任务过滤；CD2 1.1.2 加入路径过滤及“测试规则”，显示具体命中原因。[S1][s1] [S11][s11] [S16][s16] | **中等信号**：多个产品提供相关能力，但没有用户频率统计。Vane 当前按单个名称匹配，适合先补解释与预览。 |
| 飞牛影视、更多网盘、自带媒体库、AI 字幕 | SmartStrm/TgtoDrive 有飞牛影视；OpenList/CD2 扩媒体库，CD2 提供 AI 字幕。[S1][s1] [S4][s4] [S10][s10] [S11][s11] | **产品覆盖热点**：证明方向受关注，不能等同于 Vane 用户最迫切需求。要另评协议、成本和定位。 |

## 5. 建议开发优先级

以下为 2026-12-05 重排后的建议，旧 **P1-2「真实播放近期失败面板」已完成并移入 §2**。除既有 0.4 验收外，新功能仍是后续候选，不自动扩入封板范围；落地顺序同时见 [路线图](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/history/planning/roadmap-0.4.md#后续建议未列入-04-封板范围)。

工作量仅表示相对复杂度：小＝主要复用现有流程；中＝新增界面/API 与状态；大＝新增协议或迁移模型。未知的兼容问题可能改变实际范围，不作人日承诺。

| 顺位 | 建议 | 当前基础与真正增量 | 最小可验收结果 | 相对成本 / 证据 |
| --- | --- | --- | --- | --- |
| **P0-1** | **刷新 0.4 发布候选** | `43a622f` 镜像不覆盖当前代码和 `0015–0017` | 从选定干净提交构建，记录 revision/镜像身份；完成适用的默认、PG、Web、部署脚本门禁；用同一镜像重新验证旧结构到当前迁移、重启及三种密钥备份恢复 | 验证工作；已有历史测试可复用，但结果须重新取得 |
| **P0-2** | **真实环境验收与正式封板** | Intel NAS、五类客户端、双凭据串联、跨出口和长稳仍待测 | 先固定发布支持矩阵、样本规模、长稳时长和通过标准，再以同一候选完成扫码→事件→入库→刷库→预热→实际播放；记录拖动、多源、字幕、下载、转码、权限拒绝与资源占用，保留未通过项 | 验证工作，修复量待测；直接来自现有路线 |
| **P1-1** | **预构建多架构镜像与简化安装** | 已进入实现：Images 工作流及免源码包；GHCR 实际发布结果单独验收 | GitHub Actions 构建并验证 `linux/amd64`、`linux/arm64`，建议先发布 GHCR；版本标签、revision 与多架构 digest 可核对，候选不覆盖稳定标签。提供无需源码编译的 Compose、首次配置及升级步骤；保留 PG 身份隔离 | 中；可与真机验收准备并行，推送成功不等于 NAS 验收通过 |
| **P1-2** | **运维策略进入 Web UI** | 通知格式/业务回执、分流、改写和保留策略均已实现；缺 UI 和测试发送 | 分批交付通知配置/测试发送、播放规则/受限改写、保留策略；明确唯一事实源、旧配置迁移/覆盖提示、生效版本与失败回退；秘密不回显，代理策略能确认节点生效 | 中；涉及配置契约，不能只添加表单 |
| **P1-3** | **控制台会话保持** | 现为页面内存中的 Admin Bearer，刷新需重登 | 先确定安全会话方案，再验收刷新保持、到期、注销、令牌轮换撤销和请求防护；API/CLI 凭据与浏览器会话边界清晰，不以持久存储裸 Admin Token 代替设计 | 中；独立交付，不顺带扩成多用户权限系统 |
| **P1-4** | **新版 Jellyfin 兼容** | 已记录实测基线为 Emby 4.9.5.0/Jellyfin 10.10.7；本次官方发布列表标记稳定版 **12.4** [S30][s30] | 保留既有基线，增加固定版本 12.4 的权限预言机、认证头、PlaybackInfo、302、字幕/多源/转码回源验证；只修实测发现的问题，不宣称整个 12.x 已通过 | 中、范围待测；若列为 0.4 支持对象，对应验证须提前到 P0 |
| **P1-5** | **原生生态接入与受限结果回执** | 有标准 HTTP、独立 Webhook 密钥、202+run_id、管理查询和 CLI wait | 先选实际使用的一个上游及版本；固定脱敏载荷、路径映射；有界防抖合并、幂等重试；接入凭据只能查自身受理结果；忙/冷却与完成/部分失败可区分 | 中；先定义凭据归属，不能直接给现有全局密钥开放全部运行记录 |
| **P1-6** | **规则样例试跑** | 有名称排除、大小阈值、元数据开关及播放规则；无解释入口 | 输入样例名称/路径/大小/客户端条件，复用实际求值逻辑展示命中顺序、原因与结果；不扫描网盘、不修改任务；路径前缀规则另列扩展并保持旧规则语义 | 小→中；先提供轻量解释，再做执行计划 |
| **P2-1** | **Dry-Run 与四层差异报告** | 有 FULL 核对、本地检查、冲突及安全修复，缺统一计划 | 对有界目录只读展示新增、跳过、冲突及审批候选；区分网盘、登记、磁盘、媒体库的差异和未知。不修改水印/缺失计数/文件，不把查询失败算成缺失；执行前重新复核 | 中→大；与规则样例试跑分开交付 |
| **P2-2** | **任务模板、策略复制与第三方 STRM 安全迁移** | 任务逐个配置；同源 Vane STRM 可以强指纹纳管，第三方 STRM 没有导入入口 | 先做不带凭据和实体身份的策略模板；迁移先只读识别、映射预览与冲突清单，再在独立目录生成受管文件。原目录与 NFO 保留，切换媒体库由管理员执行 | 小→大，分开交付；便利性候选，频率证据较弱 |
| **P2-3** | **大库首次入库加速研究** | FULL 为逐目录 BFS，尚无目标 NAS 的大库基准 | 先测文件/目录数、请求量、耗时、峰值内存及播放受影响情况；若研究目录树/索引导入，先确认身份字段、范围与完整性，失败可回到现有列举；不让不完整快照参与删除判断 | 中→大；性能收益待测，不预设竞品速度结论 |
| **P2-4** | **播放代理细节** | 主链路 302、转码回源与源精确匹配已实现 | 分卷和复杂字幕先补实测；图片/字幕缓存、媒体源排序及外部播放器入口按真实需求分别立项，缓存与新入口不得绕过用户/实例授权，保留显式 MediaSourceId 选择语义 | 中→大；缓存加速收益和必要性待测 |
| **P3-1** | **OpenList 兜底驱动预研** | 当前仅 115；OpenList 有不自建 App ID 的 115 授权路径 [S31][s31] | 先选一个目标存储验证完整列举、身份/移动、最终直链、UA/请求头/出口和配额边界；客户端仍单跳到可用 CDN，不能依赖额外视频中转。确认能力后再决定驱动范围 | 大；可能降低自备 App ID 门槛，但增加一个上游服务依赖 |
| **P3-2** | **飞牛影视协议预研** | 已有 fnOS NAS 部署指南；媒体服务器类型当前仅 Emby/Jellyfin | 区分飞牛原生与 Emby 兼容入口，先验证鉴权、源映射、302、字幕和回源边界；协议结论先回写文档，再确认适配范围 | 大；在目标用户确定后推进 |

P0 是发布闭环，P1-1 是降低获取与安装成本；运维 UI、新会话和新驱动不应成为无限延长 0.4 的理由。P2/P3 分项立项。若目标用户明确转向多网盘或飞牛影视，可提前相应预研，但须重新确认阶段范围。

兼容回归应明确加入以下样本：

- **认证方式**：MediaWarp [PR #121][s22] 记录 Jellyfin 12 的小写 `api_key` 查询认证导致 401，改用 Authorization 头并补状态/空体校验；该提交已于 2026-09-30 合并。Vane 已支持多种令牌来源，仍须验证对新版上游的实际认证请求，不能据此直接断言 Vane 已失效。
- **字幕与媒体源一致性**：验证语言/forced 后缀、字幕与所选版本的归属、元数据更新/删除后的结果；已有同步开关不等于所有组合均已验收。P115StrmHelper 的近期提交提供了持续维护这类边界的信号。[S27][s27]
- **同 UA 多设备与多出口**：P115StrmHelper [#511][s28] 是一条在 2026-12-04 检索时开放的用户反馈，涉及同 UA 两端并发失败，尚不足以推定 115 的通用规则。Vane 应以同 NAT、不同出口、多 proxy 的真实组合验证缓存隔离，不照搬修改/复制网盘文件的规避策略。
- **多版本与分卷分别测试**：多个 MediaSource 与 `part1/part2`、CD1/CD2 是不同机制；emby2Alist [#545][s29] 是额外部分的用户需求。应先验证透明透传与现有客户端行为，再决定是否需要代码改动。

### 播放观测的关键限制

302 后媒体由播放器直接访问 CDN，Vane 无法从自身请求日志获知 CDN 的后续 200/206、403、解码失败或实际缓冲速度。需要实际客户端或其可用日志才能确认；core 自测结果不能代替客户端结果。排障不能通过公开内部 resolver、借用管理员 API Key 或跳过双层鉴权实现。

当前失败视图已有上述脱敏边界，且不写数据库：本机最近 2,000 条服务/播放日志、每 proxy 最近 200 条快照、最多 64 个远端节点；90 秒标记过期，1 小时淘汰远端节点。15 分钟/1 小时/24 小时是查询窗口，不是保证保留时长；缓存容量与重启会使记录更早消失。重复 Range 请求分别计数，不能把请求数当播放失败率。完整口径见 [播放诊断](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/playback-diagnostics.md)。

### 同步预览与对账的关键限制

现有同步本身已能发现缺失并受删除门控保护；新报告的价值是让管理员在操作前看到跨层差异。远端事实必须有明确检查时间，截断/失败保留“未知”，不能为生成漂亮的完整报告高频全盘扫描。预览后执行仍要复核版本和当前事实，不把旧预览当成可直接执行的事实。

## 6. 热点的取舍

- **继续保持边界**：TMDB 刮削/洗版重命名、FUSE/WebDAV 挂载、视频流中转/转码与 Plex 不进入当前建议。依据：[项目定位](<../../../AGENTS.md>)。
- **AI 字幕**：确有公开产品投入，但引入音频读取、算力、模型与外部 API 成本。更适合让外部字幕工具产出 SRT/ASS，再由现有同步链路接入；Vane 不宜先内置转写/翻译引擎。
- **多网盘与 App ID 门槛**：当前 0.4 仍仅聚焦 115。OpenList 文档允许使用其提供的应用参数取得授权，因此有望省去用户自建 App ID；实际可用性仍依赖该应用和所选驱动，Vane 也需新增服务连接、能力判断与故障处理。不能写成“接入即支持所有网盘并保证单跳直链”。[S31][s31]
- **媒体端删除联动网盘删除**：部分竞品已有，但它把操作扩展到远端真实文件删除，与现有受管本地删除审批不同。本轮明确不纳入建议范围；也不新增自建媒体库/播放器或 AI 字幕引擎。后几项属于本轮范围取舍，AGENTS.md 未逐项列出。
- **MCP/AI 管理入口**：MoviePilot 3.3.0 已提供个人 MCP 密钥，是可观察的生态方向。Vane 已有 REST/CLI，尚无证据说明它比兼容、失败定位和接入回执更迫切；如后续有需求，优先复用受限 API。

建议围绕“安装省心、兼容可验证、日常策略可管理、上游易接入、规则可解释”组织下一轮候选需求。实际收益应通过首次部署耗时、明确版本的播放结果、入库可见延迟、失败定位时间、每批网盘请求量与目标 NAS 资源占用验证；这些指标需要先测基线，当前没有收益百分比结论。

## 7. 来源索引

以下链接为调研时读取的官方资料；动态页面后续可能变化。S1–S29 沿用 2026-12-04 的索引，本次复核范围见 §1；S30–S31 于 2026-12-05 补充。外部 issue 为报告者的公开反馈，未全部独立复现。

- [S1 SmartStrm 官方 README：能力、Pro 与闭源说明][s1]
- [S2 SmartStrm FAQ：首播、客户端、字幕/原盘、网络边界][s2]
- [S3 SmartStrm Webhook：MoviePilot/CloudSaver/CD2 等联动][s3]
- [S4 TgtoDrive 官方 README：STRM/反代/库存/插件与部署][s4]
- [S5 TgtoDrive #191：异常文件名与冲突影响扫描，2026-11-25，检索时 open][s5]
- [S6 TgtoDrive v8.8.25 官方发布][s6]
- [S7 MoviePilot v3.3.0 官方发布][s7]
- [S8 OpenList 官方 README][s8]
- [S9 OpenList v4.2.10 官方发布][s9]
- [S10 OpenList #3263：媒体扫描/管理/Emby 兼容增强，已合并][s10]
- [S11 CloudDrive2 官方下载与更新记录][s11]
- [S12 CloudDrive2 Emby/Jellyfin 伴侣插件说明][s12]
- [S13 SmartStrm #153：Infuse 外网失败及后续讨论，2026-10，检索时 open][s13]
- [S14 SmartStrm #144：Jellyfin 12 适配反馈，2026-08，已关闭][s14]
- [S15 SmartStrm #152：115 请求无超时导致队列阻塞，2026-10，已关闭][s15]
- [S16 CloudDrive2 帮助：路径过滤与测试规则][s16]
- [S17 Jellyfin Server 12.4 官方发布][s17]
- [S18 SmartStrm 官方更新日志：URL 预览、防抖、超时与命名修复][s18]
- [S19 MediaWarp 官方 README][s19]
- [S20 MediaWarp v0.2.5 稳定版][s20]
- [S21 MediaWarp 预发布][s21]
- [S22 MediaWarp #121：Jellyfin 12 API 认证适配，已合并][s22]
- [S23 embyExternalUrl FAQ：路由、字幕与外部播放器边界][s23]
- [S24 embyExternalUrl v0.4.8 官方发布][s24]
- [S25 P115StrmHelper 作者仓 README：区分助手、存储与反代插件][s25]
- [S26 P115StrmHelper：缺失目录节点扫描恢复提交][s26]
- [S27 P115StrmHelper：字幕归属与同步删除复核提交][s27]
- [S28 P115StrmHelper #511：同 UA 并发播放反馈，2026-11-28，检索时 open][s28]
- [S29 emby2Alist #545：分卷额外部分需求，2026-10-06][s29]
- [S30 Jellyfin 官方最新发行入口：2026-12-05 指向 12.4][s30]
- [S31 OpenList 115 Open：应用参数与授权方式][s31]

[s1]: https://github.com/Cp0204/SmartStrm/blob/main/README.md
[s2]: https://smartstrm.github.io/help/faq
[s3]: https://smartstrm.github.io/settings/webhook
[s4]: https://github.com/walkingddd/TgtoDrive/blob/main/README.md
[s5]: https://github.com/walkingddd/TgtoDrive/issues/191
[s6]: https://github.com/walkingddd/TgtoDrive/releases/tag/v8.8.25
[s7]: https://github.com/jxxghp/MoviePilot/releases/tag/v3.3.0
[s8]: https://github.com/OpenListTeam/OpenList/blob/main/README.md
[s9]: https://github.com/OpenListTeam/OpenList/releases/tag/v4.2.10
[s10]: https://github.com/OpenListTeam/OpenList/pull/3263
[s11]: https://www.clouddrive2.com/download.html
[s12]: https://www.clouddrive2.com/download.html#plugin
[s13]: https://github.com/Cp0204/SmartStrm/issues/153
[s14]: https://github.com/Cp0204/SmartStrm/issues/144
[s15]: https://github.com/Cp0204/SmartStrm/issues/152
[s16]: https://www.clouddrive2.com/help.html#backup
[s17]: https://github.com/jellyfin/jellyfin/releases/tag/v12.4
[s18]: https://smartstrm.github.io/changelog
[s19]: https://github.com/AkimioJR/MediaWarp/blob/main/README.md
[s20]: https://github.com/AkimioJR/MediaWarp/releases/tag/v0.2.5
[s21]: https://github.com/AkimioJR/MediaWarp/releases/tag/pre-release
[s22]: https://github.com/AkimioJR/MediaWarp/pull/121
[s23]: https://github.com/bpking1/embyExternalUrl/blob/main/FAQ.md
[s24]: https://github.com/bpking1/embyExternalUrl/releases/tag/v0.4.8
[s25]: https://github.com/DDSRem-Dev/MoviePilot-Plugins/blob/main/README.md
[s26]: https://github.com/DDSRem-Dev/MoviePilot-Plugins/commit/82d65137ee54abb51a6de380b661a1da5299f1f6
[s27]: https://github.com/DDSRem-Dev/MoviePilot-Plugins/commit/cec64c1089e75531de3d6cf93c45febf90debb4b
[s28]: https://github.com/DDSRem-Dev/MoviePilot-Plugins/issues/511
[s29]: https://github.com/bpking1/embyExternalUrl/issues/545
[s30]: https://github.com/jellyfin/jellyfin/releases/latest
[s31]: https://doc.oplist.org/guide/drivers/115_open
