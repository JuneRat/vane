# 专项验证索引

先看[当前基线迁移](current-architecture-migration-2026-12-12.md)和[项目状态](../status.md)。各报告只证明所列版本、样本和环境，旧格式演练不代表当前恢复能力。容量结论见[容量基线](../capacity-baseline.md)。

## 架构、迁移与交付

- 2026-12-18 · [NAS 候选 511237a](nas-postgres.md#nas-候选-511237a)

- 2026-12-18 · [NAS 容器内迁移](nas-postgres.md#nas-容器内迁移)

- 2026-12-17 · [NAS 候选 4692419](nas-postgres.md#nas-候选-4692419)

- 2026-12-17 · [发布准备与本机 Webhook 验收](release-notification-2026-12-17.md)

- 2026-12-16 · [Beta 4 候选发布](nas-postgres.md#beta-4-候选发布)

- 2026-12-15 · [Beta 4 独立 PostgreSQL、空库恢复和断线重连](nas-postgres.md)

- 2026-12-15 · [Beta 3 GHCR 候选发布与升级复验](nas-single-image.md#beta-3-ghcr-候选发布与升级复验)

- 2026-12-15 · [单镜像冷备份恢复](nas-single-image.md#单镜像冷备份恢复)

- 2026-12-15 · [Beta 2 本地候选验收](nas-single-image.md#beta-2-本地候选验收) · [GHCR 双架构候选发布](nas-single-image.md#beta-2-ghcr-候选发布)

- 2026-12-15 · [GHCR 候选镜像复验与 49 项易用性复核](nas-candidate-ba808dd.md)

- 2026-12-15 · [NAS 单镜像安装演练](nas-single-image.md) · [第六阶段本地验收](nas-single-image.md#第六阶段本地验收)

- [统一替换与交付验证](redesign-delivery.md)
- 2026-12-12 · [当前开发架构迁移交付](current-architecture-migration-2026-12-12.md)
- 2026-12-11 · [正常主链路固定候选验证](mainline-candidate-2026-12-11.md) · [数据](mainline-candidate-2026-12-11.json)
- 2026-12-11 · [本地镜像替换、账号刷新与后台开放](local-image-switch-2026-12-11.md)
- 2026-12-11 · [旧架构遗留说明收尾](architecture-closeout-2026-12-11.md)
- 2026-12-11 · [专用样本真实入库与播放验证](mainline-e2e-2026-12-11.md)
- 2026-12-10 · [现行模块边界核查](module-boundaries-2026-12-10.md)

## 账号与共享访问

- [账号配额持久版本本地验证](redesign-cloud-policy.md)
- [冷却观察与持久化恢复本地验证](redesign-cloud-cooldown.md)
- [cloud 账号实体与凭据端口本地验证](redesign-cloud-account.md)
- [cloud 等待后准入本地验证](redesign-cloud-wait.md)
- [cloud 受管刷新拒绝本地验证](redesign-cloud-refusal.md)
- 2026-12-09 · [共享 cloud 本地验证证据（2026-12-09）](redesign-cloud-2026-12-09.md)

## 入库与缺失核对

- 2026-12-10 · [Open115 缺失对照记录](../library-reconciliation.md#专用样本受控对照2026-12-10) · [数据](open115-missing-controlled-2026-12-10.json) · [证明](open115-missing-controlled-2026-12-10-proof.json)
- [接续第 6 项：library 物化应用服务验证](redesign-library-materialization.md)
- [library 实体与入库规则本地验证](redesign-library-entities.md)
- [Library 管理闭环验证](redesign-library-management.md)
- [Library 物化正确性保护验证](redesign-library-correctness.md)
- [Library 固定请求执行与恢复验证](redesign-library-execution.md)
- 2026-12-11 · [目录核验失败与自动轮转接续验证](library-rotation-verification-2026-12-11.md)
- 2026-12-11 · [共用清理门控候选的有限交付验证](recovery-library-cleanup-candidate-2026-12-11.md) · [数据](recovery-library-cleanup-candidate-2026-12-11.json)
- 2026-12-11 · [FULL 与审批清理门控收拢验证](library-cleanup-unification-2026-12-11.md) · [数据](library-cleanup-unification-2026-12-11.json)
- 2026-12-10 · [消失目录已知子树核对验证](library-subtree-reconciliation-2026-12-10.md) · [数据](library-subtree-reconciliation-2026-12-10.json)
- 2026-12-10 · [已知子树核对的固定候选](recovery-library-subtree-candidate-2026-12-10.md) · [数据](recovery-library-subtree-candidate-2026-12-10.json)

## 整理与命名

- [organizer 执行与恢复服务本地验证](redesign-organizer-execution.md)
- [organizer 完整观察服务本地验证](redesign-organizer-observation.md)
- 2026-12-12 · [整理、入库与双媒体刷新交接验证](organizer-library-media-handoff-2026-12-12.md)
- 2026-12-12 · [整理 AI 接口兼容修复](organizer-ai-compatibility-2026-12-12.md)
- 2026-12-12 · [整理 AI 命名首版验证](organizer-ai-naming-2026-12-12.md)
- 2026-12-12 · [多视频与字幕的整理入库交接](organizer-multi-video-handoff-2026-12-12.md)
- 2026-12-12 · [三文件真实整理与入库刷新验证](organizer-live-handoff-2026-12-12.md)
- 2026-12-10 · [目录当前名称处置的新固定候选](recovery-current-directory-candidate-2026-12-10.md)
- 2026-12-10 · [目录受检当前位置处置的新固定候选](recovery-current-directory-location-candidate-2026-12-10.md)
- 2026-12-10 · [父路径阻挡与当前位置处置的固定交付候选](recovery-current-location-candidate-2026-12-10.md)
- 2026-12-10 · [未知整理的原文件当前位置核验](organizer-current-location-2026-12-10.md)
- 2026-12-10 · [未知 mkdir 有限非空内容核验验证](organizer-current-directory-contents-2026-12-10.md)
- 2026-12-10 · [未知 mkdir 当前名称核验验证](organizer-current-directory-2026-12-10.md)
- 2026-12-10 · [未知 mkdir 受检当前位置核验验证](organizer-current-directory-location-2026-12-10.md)
- 2026-12-10 · [有限非空目录处置的新固定候选](recovery-current-directory-contents-candidate-2026-12-10.md)
- 2026-12-10 · [当前位置处置的备份还原回归](organizer-current-location-backup-2026-12-10.md)

## 媒体、播放与容量

- 2026-12-14 · [自动调度与双任务物化播放分段复测](scheduled-playback-2026-12-14.md)
- 2026-12-14 · [并发测试隔离、任务摘要查询与播放短窗口复核](backend-queries-2026-12-14.md)
- 2026-12-12 · [物化吞吐与全程压力接续](materialization-throughput-2026-12-12.md)
- 2026-12-12 · [物化准备与播放抗干扰接续](materialization-performance-2026-12-12.md)
- 2026-12-12 · [当前容量基线与本地镜像交付](capacity-current-2026-12-12.md)
- 2026-12-12 · [当前多 proxy 覆盖与双进程重启](proxy-node-restart-2026-12-12.md)
- 2026-12-12 · [三文件媒体发现与现有预热核查](media-discovery-prewarm-2026-12-12.md)

## 恢复、凭据与数据保护

- 2026-12-10 · [本地意向的父路径阻挡核验](recovery-parent-obstacles-2026-12-10.md)
- 2026-12-10 · [本地意向恢复的独立管理入口](recovery-local-management-2026-12-10.md)
- 2026-12-10 · [未决本地意向恢复验证](recovery-local-intents-2026-12-10.md)
- 2026-12-10 · [新还原身份与 prepared 证据验证](recovery-restore-identity-2026-12-10.md)
- 2026-12-10 · [整体恢复的本地根对象身份验证](recovery-root-identity-2026-12-10.md)
- 2026-12-10 · [成套备份工具验证](recovery-paired-backup-2026-12-10.md)
- 2026-12-10 · [成套凭据恢复与候选验证](recovery-paired-restore-2026-12-10.md)
- 2026-12-10 · [媒体根重建与联合恢复验证](recovery-paired-media-2026-12-10.md)
- 2026-12-10 · [凭据日志复制执行与结算验证（2026-12-10）](recovery-credential-execution-2026-12-10.md)
- 2026-12-10 · [凭据日志 catalogue 文件核验验证（2026-12-10）](recovery-credential-catalogue-2026-12-10.md)
- 2026-12-10 · [凭据恢复管理闭环验证](recovery-credential-management-2026-12-10.md)
- 2026-12-10 · [凭据恢复日志只读核验验证](recovery-credential-journal-review-2026-12-10.md)
- 2026-12-10 · [凭据恢复授权证明验证](recovery-credential-authorizations-2026-12-10.md)
- 2026-12-10 · [凭据复制归档领域协议验证](recovery-credential-copy-protocol-2026-12-10.md)
- 2026-12-10 · [凭据复制归档持久审计验证（2026-12-10）](recovery-credential-dispositions-2026-12-10.md)

## NAS Beta 1

2026-12-14，源码 `1aa80c5`，macOS arm64、OrbStack、Compose 5.5.0，目标 linux/amd64。因 Rust 镜像层下载缓慢停止完整多阶段构建，改用 Rust 1.98.1 的 x86_64-unknown-linux-musl 目标交叉编译。首次链接缺少 ring 和 blake3 符号，显式链接本次编译的两个依赖的目标文件后通过，沿用 Dockerfile 的 Debian 运行阶段。

按[全新安装](../nas-install.md)在临时项目执行初始化，重复执行被拒。移除端口映射、关闭外网、缩短数据库健康检查间隔。空 PostgreSQL 18 仅有成功基线 2026121201，运行角色非超级用户。检查主密钥存在、Movies 和 TV 可写、版本及健康状态，保留卷强制重建后再次健康。临时项目及卷已清理。未连接 NAS、Emby 或 115。

离线包 `vane-0.5.0-beta.1-amd64.tar.gz` 的 SHA-256 为 `d0673c57621a204270b762dc067c2e5f9a559aa6c0579bfd3f0ce875c9f2b1ca`。本机导出及重新加载通过，Vane 和 PostgreSQL 镜像 ID 前缀分别为 `b45eb960c7f4`、`21972f924ebc`。
