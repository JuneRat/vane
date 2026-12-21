# 验证记录

每份记录只覆盖所列版本与环境。当前候选的缺口见[项目状态](../status.md)。区分外部 HTTP Mock、隔离容器和真实客户端的结果。

| 范围 | 证据 |
| --- | --- |
| 部署 | [Beta 7 预发布](nas-postgres.md#beta-7-预发布) · [Beta 5 预发布](nas-postgres.md#beta-5-预发布) · [Beta 4 与 511237a](nas-postgres.md) · [通知与发布](release-notification-2026-12-17.md) · [ba808dd](nas-candidate-ba808dd.md) · [旧单镜像](nas-single-image.md) · [Beta 1](#nas-beta-1) |
| 版本与迁移 | [2026-12-12 新基线](current-architecture-migration-2026-12-12.md) · [本地镜像切换](local-image-switch-2026-12-11.md) · [固定候选](mainline-candidate-2026-12-11.md)（[数据](mainline-candidate-2026-12-11.json)） · [真实入库与播放](mainline-e2e-2026-12-11.md) · [早期交付](redesign-delivery.md) |
| 真实环境 | [人工反馈](manual-acceptance.md) · [客户端记录与模板](client-acceptance.md) · [媒体发现](media-discovery-prewarm-2026-12-12.md) · [节点隔离与重启](proxy-node-restart-2026-12-12.md) |
| 115 | [接口事实](../api/115.md) · [事件](../api/115-events.md) · [受控缺失样本](open115-missing-controlled-2026-12-10.json) · [接续证明](open115-missing-controlled-2026-12-10-proof.json) |
| 媒体协议 | [Emby 与双端预热](../api/emby.md) · [Jellyfin](../api/jellyfin.md) |
| 目录核对 | [轮转](library-rotation-verification-2026-12-11.md) · [子树](library-subtree-reconciliation-2026-12-10.md) · [清理门控](library-cleanup-unification-2026-12-11.md) · [子树恢复](recovery-library-subtree-candidate-2026-12-10.md) · [清理恢复](recovery-library-cleanup-candidate-2026-12-11.md) |
| 整理 | [真实 KEEP](organizer-live-handoff-2026-12-12.md) · [多视频与字幕](organizer-multi-video-handoff-2026-12-12.md) · [双媒体刷新](organizer-library-media-handoff-2026-12-12.md) · [AI 命名](organizer-ai-naming-2026-12-12.md) · [兼容修复](organizer-ai-compatibility-2026-12-12.md) |
| 容量 | [基线与失败样本](capacity-baseline.md) · [当前架构](capacity-current-2026-12-12.md) · [物化准备](materialization-performance-2026-12-12.md) · [吞吐](materialization-throughput-2026-12-12.md) · [查询与短窗](backend-queries-2026-12-14.md) · [调度复测](scheduled-playback-2026-12-14.md) · [原始 JSON](evidence) |

## 恢复演练

2026-12-10 旧基线的隔离验证，供核对故障边界。当前恢复以[部署与维护](../deployment.md#隔离恢复)为准。

- [成套备份](recovery-paired-backup-2026-12-10.md) · [凭据还原](recovery-paired-restore-2026-12-10.md) · [媒体根恢复](recovery-paired-media-2026-12-10.md) · [还原身份](recovery-restore-identity-2026-12-10.md) · [根身份](recovery-root-identity-2026-12-10.md)
- [本地意向](recovery-local-intents-2026-12-10.md) · [父路径阻挡](recovery-parent-obstacles-2026-12-10.md) · [凭据日志执行与结算](recovery-credential-execution-2026-12-10.md) · [文件核验](recovery-credential-catalogue-2026-12-10.md)
- 未知写入的固定候选矩阵涵盖[文件位置](recovery-current-location-candidate-2026-12-10.md)、[目录名](recovery-current-directory-candidate-2026-12-10.md)、[目录位置](recovery-current-directory-location-candidate-2026-12-10.md)和[非空目录](recovery-current-directory-contents-candidate-2026-12-10.md)。

## 阶段回归

2026-12-09 至 11 日的模块迁移、请求调度和处置界面回归保存在 [Git 快照](https://github.com/JuneRat/vane/tree/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation)。其中[等待后准入](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/redesign-cloud-wait.md)首次 4/5，因夹具在同一观察冻结触发过期保护，改为后续观察后 5/5。阶段通过数不累计为当前版本验收。

## NAS Beta 1

2026-12-14，源码 `1aa80c5`，macOS arm64、OrbStack、Compose 5.5.0，目标 linux/amd64。因 Rust 镜像层下载缓慢停止完整多阶段构建，改用 Rust 1.98.1 的 x86_64-unknown-linux-musl 目标交叉编译。首次链接缺少 ring 和 blake3 符号，显式链接本次编译的两个依赖的目标文件后通过，沿用 Dockerfile 的 Debian 运行阶段。

按当时的飞牛模板在临时项目执行初始化，重复执行被拒。移除端口映射、关闭外网、缩短数据库健康检查间隔。空 PostgreSQL 18 仅有成功基线 2026121201，运行角色非超级用户。检查主密钥存在、Movies 和 TV 可写、版本及健康状态，保留卷强制重建后再次健康。临时项目及卷已清理。未连接 NAS、Emby 或 115。

离线包 `vane-0.5.0-beta.1-amd64.tar.gz` 的 SHA-256 为 `d0673c57621a204270b762dc067c2e5f9a559aa6c0579bfd3f0ce875c9f2b1ca`。本机导出及重新加载通过，Vane 和 PostgreSQL 镜像 ID 前缀分别为 `b45eb960c7f4`、`21972f924ebc`。
