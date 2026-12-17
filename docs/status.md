# 项目状态

更新于 2026-12-17。`0.5.0-beta.4` 已发布 [GHCR 双架构候选镜像](validation/nas-postgres.md#beta-4-候选发布)，尚未打版本标签。上一个版本 Beta 3 已发布 [GHCR 双架构候选镜像并完成升级复验](validation/nas-single-image.md#beta-3-ghcr-候选发布与升级复验)，尚未发布版本标签。新架构已完成本地切换，正常业务已获[用户人工验收](manual-acceptance.md#2026-12-12-人工验收反馈)。性能优化暂缓。

## 当前工作

| 范围 | 当前依据 |
| --- | --- |
| 易用性 | [NAS 安装与首次引导](nas-install.md)已支持一次性设密、NAS 地址确认和媒体库连接检查，已整合连接管理，支持按来源查看[媒体库输出与绑定](library-materialization.md#多目标-strm-输出)及选择本地目录。[重构计划](usability-roadmap.md)已完成[第六阶段本地验收](validation/nas-single-image.md#第六阶段本地验收)，真机待测。Beta 3 本地交付范围见下文，[Beta 4 后续易用性修订](usability-roadmap.md#beta-4-后续易用性修订)第一批已在本地完成登录、下载、授权、表单与恢复指引修复（截至 `f1ca0aa`）。第二批已在正式控制台实现分组导航、旧链接兼容、首页直达整理待核验记录、播放失败跳转自检，以及加载、空列表和读取失败提示。首页仅显示接口提供的统计，[交互原型](prototypes/console.html)中的影片追踪仍属后续计划。第三批已在本地补齐挂载提示、访问方向、播放验证绑定检查及[首播记录](playback-diagnostics.md#首播记录)。第五批已在本地补齐恢复阻断指引、终态停止轮询、翻页清空旧文件选择和按需刷新配置接口。基线 60 秒首页轮询从空库 36 次、空闲或运行中 54 次降为 18 次和 36 次。Web 117 项回归及隔离 PostgreSQL 18 真实后端浏览器回归通过和[真实后端浏览器回归](browser-e2e.md)通过。网盘与媒体服务使用模拟，未更新候选镜像，真实 NAS 挂载、客户端直放和转码回源待测。 |
| 源码 | Vane 镜像不含 PostgreSQL。默认 Compose 启动独立 PG，也可[使用已有实例](nas-install.md#使用已有-postgresql)。保留 [STRM 解析端口配置](nas-install.md)、[建库与绑定引导](media-integration.md#创建与绑定媒体库)、[首页首扫与刷库诊断](playback-diagnostics.md#首页首次扫描与刷库)及[收件箱目录对比](inbox-organizer.md#从规则到人工核对)。尚未切换现有实例 |
| 最近记录的本地运行实例 | [AI 兼容修复 `09b7069`](validation/organizer-ai-compatibility-2026-12-12.md)，切换时保留 17 条媒体登记和 17 个文件 |
| 最近记录的公开版本 | [v0.4.0-rc.8](history/releases/release-0.4.0-rc.8.md)，旧安装和升级指南仅适用于对应版本 |
| 数据兼容性 | PostgreSQL 18，基线 `2026121201`。使用新项目和空库，不提供旧单容器或 0.4 数据升级。恢复要求 [format 3 成套备份](paired-backup.md) |

## 已交付范围

| 功能 | 已有实现与证据 |
| --- | --- |
| 入库 | 手动扫描、CLI、周期增量和[外部触发](ecosystem-triggers.md)共用持久请求。手动完整扫描只新增或更新 |
| 多目标映射 | [STRM 独立输出](library-materialization.md#多目标-strm-输出)支持共享来源列举、独立写入和按实例刷新，待真实 NAS 挂载与播放验收 |
| 整理 | [收件箱整理](inbox-organizer.md)支持电影与剧集模板、整理前后对照、批量选择、手动与定时预演、显式授权自动归档及入库和媒体刷新。自动归档待真实 NAS 验收。最近一次交付时真实整理写入关闭 |
| 命名 | [规则优先，AI 兜底](organizer-ai-naming.md)。支持按规则选择服务、仅限本地或明确授权外部接口，显式测试使用合成名称。最近记录中 AI 未配置 |
| 播放 | 首页支持[最近入库与影片追踪](playback-diagnostics.md#从最近入库追踪影片)。Direct Play 单跳 302，转码透明回源。已有[逐节点授权](proxy-grants.md)及[隔离重启验证](validation/proxy-node-restart-2026-12-12.md) |
| 数据与恢复 | 已完成[本地新基线切换](validation/current-architecture-migration-2026-12-12.md)。无法确认结果的整理写入继续保护，处置范围见[整理核验](organizer-disposition.md) |

## Beta 3 候选版

- **安装与首次使用**　已提交固定摘要 Compose、首页首扫前的服务器启用状态和路径映射检查。94 项 Web 回归通过。
- **收件箱**　已提交同组视频目标文件夹批量应用、逐项变化预览和本组撤销。5 项定向回归通过。
- **媒体库**　已提交按网盘文件 ID 核对同来源其他输出，并跳转到对应文件详情。3 项定向回归通过。
- **诊断**　[自检报告](playback-diagnostics.md)已通过 Chromium 实际下载及 JSON 字段校验。
- **通知**　[整理异常通知](admin-policies.md#整理异常通知)已关联整理、同步和入库结果。执行详情显示最近投递结果与重试时间，已用 PostgreSQL 18 和离线接收端验证。真实接收端待测。
- **维护**　当时的单镜像升级与备份向导支持本地版本比较和离线步骤下载。ARM64 上已通过 Beta 2 到 Beta 3 的隔离升级和冷备份恢复，真实 NAS 仍待验收。

## 下一步

1. **NAS 与播放**　按[全新安装指南](nas-install.md)建立独立实例。Emby 媒体库此前未包含产物目录。纳入目录后，确认三条归档的发现结果，再用真实客户端核对播放和多节点隔离。已有人工反馈未提供逐项实测记录。
2. **真实 AI**　启用前先显式测试接口，再用获准样本预演并检查命名质量。实际改名归档需要明确对象和动作，旧样本授权不延续。

## R3 当前剩余范围

- **缺失判定**　仍需第二个 115 账号与明确的不可访问对象做权限对照。`430004` 和成功空 `data` 继续视为未知。[目录核对](library-reconciliation.md)的实际自动删除保持关闭。
- **自动清理**　协议证据和操作授权齐备后，再验证宽限、预算、逐对象复核和非受管文件保护。
- **容量与长稳**　[12 月 14 日分段复测](validation/scheduled-playback-2026-12-14.md)中，双任务物化两窗通过，自动调度短窗 p95 增量超限 3.12 ms，全窗通过。AUD-14 暂缓，保留未关闭状态，暂停取链耗时分析、性能调优和追加压测。NAS 实测和 6 小时、24 小时长稳仍待验证。

## 相关记录

[文档导航](README.md) · [现行架构](architecture.md) · [数据库](database.md) · [设计目标与批次](prototype-architecture-redesign.md) · [截至 2026-12-12 的逐批记录](history/status-2026-12-12.md)

本页维护当前结论和待办。具体验证步骤、版本与失败样本保存在对应专题或验证记录中。
