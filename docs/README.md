# 文档导航

更新日期：2026-12-12。当前工作为原型架构重设计，入口文档只维护各自负责的事实，避免重复记录整份发布历史。

## 从这里开始

| 需要了解 | 入口 | 文档角色 |
| --- | --- | --- |
| 当前做到哪里 | [项目状态](status.md) | 当前工作、已有发布基线、未完成验证 |
| 接下来如何设计和实施 | [原型架构重设计](prototype-architecture-redesign.md) | 已确认产品目标与技术方案；明确标注尚未实现 |
| 将当前工作交给新会话 | [2026-12-08 交接说明](handoff-2026-12-08.md) | 带日期的工作区快照、接续入口和注意事项；后续进度仍以项目状态为准 |
| 开发规则 | [AGENTS.md](../AGENTS.md) | 当前依赖原则、编码、安全和验证要求 |
| 现有系统如何工作 | [架构概览](architecture.md) | 当前本地原型行为、职责与信任边界；旧基线另链 |
| 现有数据如何组织 | [数据库概览](database.md) | 现有数据分组、不变量、迁移与恢复入口 |
| 精确旧契约 | [实现基线参考](reference/README.md) | 按需查阅字段、接口、历史阶段边界 |

## 功能、协议与集成

| 主题 | 文档 |
| --- | --- |
| 115 账号与授权 | [全局设置与资料](open115-account-settings.md)、[一次扫码双凭据](open115-single-scan-auth.md) |
| 115 变化发现与云下载 | [事件协议与限制](open115-events.md)、[云下载任务](open115-offline-tasks.md) |
| 收件箱整理 | [业务契约](inbox-organizer.md)、[命名方案与 AI 兜底](organizer-ai-naming.md)、[写接口协议实测](open115-organizer.md)、[未发布的格式扩展](inbox-organizer-formats.md)、[部署与恢复](inbox-organizer-deployment.md)、[R3 核验与显式处置](organizer-disposition.md) |
| 播放与媒体集成 | [R3 media 域与后台准入](media-integration.md)、[R2 节点授权](proxy-grants.md)、[Jellyfin 网页播放](jellyfin-web-playback.md)、[MediaInfo 预热与保存器边界](mediainfo-prewarm.md)、[客户端验收](client-acceptance.md) |
| 外部触发与规则 | [持久入库请求、手动扫描、增量 cron 与事件批次](library-requests.md)、 [Webhook 接入](ecosystem-triggers.md)、[规则样例试跑](rule-previews.md) |
| 本地物化与受管内容 | [library 物化应用服务与恢复资格](library-materialization.md) |
| 自动核对与覆盖 | [R3 目录观察、已知子树核对与自动缺失处置](library-reconciliation.md) |
| 共享账号访问与凭据编排 | [cloud 职责与窄端口](cloud-access.md)、[凭据日志复制归档、管理处置与接续](credential-journal-disposition.md) |
| 请求速率与后台容量 | [共享限流、后台份额和整理准入](resource-admission.md) |
| 管理与授权 | [日常策略设置](admin-policies.md)、[浏览器会话](browser-sessions.md)、[管理 CLI](admin-cli.md)、[R3 退役和历史保留](resource-lifecycle.md) |

专题分别标明已发布行为、本地原型增量或具名协议实验。R1 请求模型已有本地实现，R2 已接入整理统一交接与逐节点授权，R3 已接入持久单层观察、目录轮转及已知子树核对；Open115 已核实官方正文与真实只读响应，单组受控删除/回收/还原已完成，确定缺失仍缺权限对照，实际自动清理保持关闭，整体自动收敛及容量仍待完成。具体结论保留原服务端版本、样本与日期；未验证组合继续标注未覆盖。

## 部署、运维与验证

- 安装：[预构建镜像](deploy-images.md)、[飞牛 NAS](deploy-fnos.md)、[0.4 既有部署升级](upgrade-0.4.md)。
- 运维：[事件告警与监控](operations-p0.md)、[同步策略与客户端边界](operations-p1.md)、[历史保留和节点观测](operations-p2.md)、[播放诊断](playback-diagnostics.md)。
- 数据保护：[数据库与恢复入口](database.md#备份与恢复)、[数据库与凭据数据盘成套备份](paired-backup.md)、[旧备份恢复后的写入准入](recovery-admission.md)。
- 原型交付：[切换对象、数据映射与恢复方案](prototype-delivery.md)、[本地镜像替换、账号刷新与后台开放](validation/local-image-switch-2026-12-11.md)、[当前主链路固定候选](validation/mainline-candidate-2026-12-11.md)、[第 8 项隔离基线](validation/redesign-delivery.md)、[前代恢复增量候选](validation/recovery-library-cleanup-candidate-2026-12-11.md)、[有限非空目录的本地验证](validation/organizer-current-directory-contents-2026-12-10.md)。
- 清理门控验证：[FULL 与审批规则收拢、迁移 0039 和原生恢复](validation/library-cleanup-unification-2026-12-11.md)。
- 当前开发迁移：[无兼容的领域与空库基线交付](validation/current-architecture-migration-2026-12-12.md)。
- 整理命名增量：[规则优先与 AI 兜底首版验证](validation/organizer-ai-naming-2026-12-12.md)、[空拒答、JSON 兼容模式与显式接口测试](validation/organizer-ai-compatibility-2026-12-12.md)，真实接口与授权样本仍需独立验收。
- 历史收尾验证：[旧架构遗留说明](validation/architecture-closeout-2026-12-11.md)、[专用样本真实入库与播放](validation/mainline-e2e-2026-12-11.md)、[整理、入库与双媒体刷新隔离交接](validation/organizer-library-media-handoff-2026-12-12.md)、[三文件真实 KEEP 归档与入库刷新](validation/organizer-live-handoff-2026-12-12.md)、[三文件媒体发现与现有预热](validation/media-discovery-prewarm-2026-12-12.md)、[同目录多视频字幕入库交接](validation/organizer-multi-video-handoff-2026-12-12.md)、[当前多 proxy 与双进程重启](validation/proxy-node-restart-2026-12-12.md)。
- 人工验收：[正常业务清单与通过反馈](manual-acceptance.md)，本批按用户反馈通过；已有自动化证据复用，Missing、自动清理和目标容量仍保留各自未验收范围。
- 开发验证：[前端开发](../web/README.md)、[真实后端浏览器回归](browser-e2e.md)。
- 容量验证：[离线容量与播放干扰基线](capacity-baseline.md)、[当前固定源码基线与本地镜像交付](validation/capacity-current-2026-12-12.md)、[物化准备修复、隔离配对结果与固定镜像](validation/materialization-performance-2026-12-12.md)、[物化吞吐与全程压力接续](validation/materialization-throughput-2026-12-12.md)。

## 历史与审计

[历史索引](history/README.md)保存旧版本发布、阶段验收、完成的修复批次、旧路线图与调研。历史记录不再承担当前计划入口，也不自动授权新的部署或写操作。

[审计总计划](audit/00-master-plan.md)及原始报告继续保留审计编号和证据链。AUD-14 已有[离线容量证据](capacity-baseline.md)，仍待物化抗干扰与 NAS 验证，文档归档不代表该项关闭，也不代表新架构经过审计。

## 维护规则

1. 当前进度只在 `status.md` 更新；设计选择与实施批次只在重设计方案更新；发布结果只写对应发布记录。
2. 功能行为变更直接修订对应契约，历史验证记录注明版本和时间；新方案不伪装成现有行为。
3. 过时路线图、完成批次和重复进展移入历史目录。仍有参考价值的协议限制、恢复依据和失败记录保留。
4. 移动文档同步调整引用路径与章节锚点。主文档提供概要与精确入口，不复制整份历史清单。
5. 新架构实现一个子系统后，同步更新其现行说明，并收窄旧基线的适用范围，避免长期维护两套相互冲突的规则。
6. 带日期的交接说明只保存当时工作区与接续上下文，不成为第二份长期状态或路线图；后续仍更新对应权威文档，失效交接按需移入历史目录。
