# 项目状态

截至 2026-12-18，`0.5.0-beta.5` 为待发布候选版本。上一候选 `0.5.0-beta.4` 已发布 [GHCR 双架构镜像 511237a](validation/nas-postgres.md#nas-候选-511237a)，尚未打版本标签。最近记录的公开版本为 [v0.4.0-rc.8](history/releases/release-0.4.0-rc.8.md)。[本地基线切换](validation/current-architecture-migration-2026-12-12.md)和[正常业务人工反馈](validation/manual-acceptance.md#2026-12-12-人工验收反馈)仅覆盖各自批次，未将已有实例切至本候选。

## 交付范围

- [安装](deployment.md)支持独立 PostgreSQL 18 或专用已有库，启动时迁移。全新项目和空库起步，旧单容器与 0.4 库无直接升级路径。
- 源码已增加[输出目录自检](features.md#输出目录自检)，可在绑定媒体服务器前验证原子替换和冲突还原。Beta 5 候选将包含此改动，真实 NAS 挂载仍待验。
- [入库与整理](features.md)覆盖手动、CLI、周期增量和外部触发，支持独立输出、收件箱预演、授权归档、规则优先与可选 AI 命名。最近实机记录中整理写入关闭，AI 未配置。
- [播放](features.md#播放与隔离)支持 Emby、Jellyfin、逐节点授权、直放 302 与转码回源。控制台可查首扫、刷新、影片进度和异常处置。
- [发布与通知回归](validation/release-notification-2026-12-17.md)覆盖 121 项 Web 测试、隔离 PG18 浏览器流程和本机 Webhook。网盘和媒体服务使用模拟。

## 验收缺口与近期工作

| 事项 | 下一步 |
| --- | --- |
| NAS 与首播 | 新建隔离实例。此前 Emby 未包含产物目录，挂载后先核对[三条归档的实际发现](validation/media-discovery-prewarm-2026-12-12.md)，再验多输出更新、[客户端直放与转码](validation/client-acceptance.md)、多节点隔离和撤权 |
| 真实接入 | 一次扫码、自动归档、AI 命名质量和外部通知渠道待验。先用合成名测试，再用获准样本预演。真实改名移动须另有明确对象和动作 |
| 115 清理 | [缺失判定](api/115.md#缺失判定)缺第二账号权限对照。自动删除关闭。取得可靠证据和授权后再验宽限、预算、逐项复核与非受管文件保护 |
| 容量与长稳 | [12 月 14 日分段复测](validation/scheduled-playback-2026-12-14.md)双任务物化两窗通过，自动调度短窗 p95 增量超限 3.12 ms，全窗通过。AUD-14 未关闭，性能分析、优化与追加压测暂缓。NAS 及 6 小时、24 小时长稳待验 |

[产品方向与验收目标](roadmap.md) · [架构](architecture.md) · [验证记录](validation/README.md)
