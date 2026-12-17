# 文档导航

先看[管理员手册](administrator.md)了解当前产品流程，再看[项目状态](status.md)了解源码版本、交付范围与待验收项。开发前阅读[协作规范](../AGENTS.md)。

## 产品入口

- [管理员手册](administrator.md)按安装、授权、同步目录、首播和排障组织操作步骤。
- [术语与控制台入口](terminology.md)统一当前页面名、文件概念和完成判定。
- [项目状态](status.md)只维护当前实现、验证结论和真实缺口。


| 需要了解 | 入口 |
| --- | --- |
| 实现与存储 | [现行架构](architecture.md) · [数据库与版本边界](database.md) |
| 产品目标 | [NAS 易用性重构](usability-roadmap.md) · [设计决策与验收标准](prototype-architecture-redesign.md) |
| 开发版部署 | [NAS 全新安装](nas-install.md) · [首次安装与镜像切换](prototype-delivery.md) · [成套备份](paired-backup.md) · [恢复写入准入](recovery-admission.md) |
| 0.4 系列 | [镜像安装](deploy-images.md) · [飞牛 NAS](deploy-fnos.md) · [旧版升级](upgrade-0.4.md) |
| 验证与验收 | [专项验证索引](validation/README.md) · [人工验收](manual-acceptance.md) · [容量基线](capacity-baseline.md) |

## 功能、协议与集成

| 主题 | 文档 |
| --- | --- |
| 115 账号与授权 | [全局设置与资料](open115-account-settings.md)、[一次扫码双凭据](open115-single-scan-auth.md) |
| 115 变化发现与云下载 | [事件协议与限制](open115-events.md)、[云下载任务](open115-offline-tasks.md) |
| 整理归档 | [业务契约](inbox-organizer.md)、[整理与多目标入库方案](organizer-roadmap.md)、[命名方案与 AI 兜底](organizer-ai-naming.md)、[写接口协议实测](open115-organizer.md)、[未发布的格式扩展](inbox-organizer-formats.md)、[RC8 部署记录](inbox-organizer-deployment.md)、[核验与显式处置](organizer-disposition.md) |
| 播放与媒体集成 | [media 域与后台准入](media-integration.md)、[节点授权](proxy-grants.md)、[Jellyfin 网页播放](jellyfin-web-playback.md)、[MediaInfo 预热与保存器边界](mediainfo-prewarm.md)、[客户端验收](client-acceptance.md) |
| 外部触发与规则 | [持久入库请求、手动扫描、增量 cron 与事件批次](library-requests.md)、 [Webhook 接入](ecosystem-triggers.md)、[规则样例试跑](rule-previews.md) |
| 同步目录输出与托管文件 | [同步目录输出、物化与恢复资格](library-materialization.md) |
| 自动核对与覆盖 | [目录观察、已知子树核对与自动缺失处置](library-reconciliation.md) |
| 共享账号访问与凭据编排 | [cloud 职责与窄端口](cloud-access.md)、[凭据日志复制归档、管理处置与接续](credential-journal-disposition.md) |
| 请求速率与后台容量 | [共享限流、后台份额和整理准入](resource-admission.md) |
| 管理与授权 | [日常策略设置](admin-policies.md)、[浏览器会话](browser-sessions.md)、[管理 CLI](admin-cli.md)、[退役和历史保留](resource-lifecycle.md) |

## 运维与开发

- [告警监控](operations-p0.md) · [同步策略与客户端](operations-p1.md) · [保留策略与节点观测](operations-p2.md) · [播放诊断](playback-diagnostics.md)
- [前端开发](../web/README.md) · [浏览器回归](browser-e2e.md)
- [历史索引](history/README.md) · [旧实现参考](reference/README.md) · [审计计划](audit/00-master-plan.md)

历史操作与授权仅适用于原批次。维护规则见[文档同步规范](../AGENTS.md#5-git-提交与文档同步规范)。
