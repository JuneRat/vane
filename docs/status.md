# 项目状态

截至 2026-12-22，`0.6.0` 为当前发布版本。上一预览版 [v0.5.0-beta.7](https://github.com/JuneRat/vane/releases/tag/v0.5.0-beta.7)（`06af459`）的 [GHCR 双架构镜像与部署包](validation/nas-postgres.md#beta-7-预发布)已核验，已有实例未切换。

## 交付范围（发布版）

- [安装](deployment.md)支持独立 PostgreSQL 18（零必填环境变量）或单一 `VANE_DATABASE_URL` 接入已有 PostgreSQL 15+，默认仅需 2 个端口（`10032` Web 管理与局域网 `/p/` 解析 + `10033` 播放代理）、支持标准 `PUID`/`PGID`/`UMASK` 与启动自动迁移，并保留加固双角色模式。全新项目和空库起步，旧单容器与 0.4 库无直接升级路径。
- 新增[输出目录自检](features.md#输出目录自检)与[受管 STRM 地址迁移](features.md#受管-strm-地址迁移)，支持绑定前原子替换自检以及变更 NAS IP/端口后的一键预览与原子批量改写。
- [入库与整理](features.md)覆盖手动、CLI、周期增量和外部触发（含免脚本生态兼容 Webhook `/api/v1/library/webhook`），支持独立输出与 `/media` 安全新建子目录、收件箱预演、授权归档（`KEEP`、`MOVE_TO_TRASH_DIR` 和手动策略确认后移入 115 回收站、单剧与整库多季 `Season XX` 自动追加、后到独立字幕自动归位）、规则优先与可选 AI 命名，并支持可选日常入库/整理完成通知。最近实机记录中整理写入关闭，AI 未配置。
- [播放与控制台](features.md#播放与隔离)支持 Emby、Jellyfin、全局内部解析白名单、按方言校验的用户策略、直放 302 与转码回源；Web 控制台已覆盖分域持久化 API 密钥、Webhook 凭据、日常维护暂停/继续与备份恢复确认分离以及在线改密（含宿主机 `vane reset-password`）。
- 近期代码减负将整理事后法证核验与重型恢复日志子系统精简为日常维护暂停与备份恢复确认两档开关，并修复独立输出自动补偿在连续增量与离线挂载下的漏片边界，全工作区净精简逾 2.3 万行代码；Jellyfin 认证头已统一升级为 `Authorization: MediaBrowser Token="..."` 以适配 Jellyfin 12.x 默认关闭旧认证（已在 Jellyfin 12.4.0 实测通过读库与条目查询）。全部 Rust、Playwright、Python、隔离 PostgreSQL 18 及隔离 Emby 4.9.5.0 / Jellyfin 10.10.7 权限回归通过；网盘使用模拟，目标 NAS 真机与 Jellyfin 12.4.0 用户令牌播放链路仍待验。

## 验收缺口与近期工作

源码开发版从空库启动，采用 UID 地址和全局内部解析来源。控制台已移除首页向导，[创建同步目录](guide.md#从空项目到第一部影片)时可设置 NAS 地址、选择元数据预设并在保存后自检，媒体服务器可稍后接入。内置代理可脱离同步任务取链，删除任务释放目录。旧版本不能直接升级，目标 NAS 尚未切换。

| 事项 | 下一步 |
| --- | --- |
| NAS 与首播 | 新建隔离实例，逐个自检真实 NAS 挂载。此前 Emby 未包含产物目录，挂载后先核对[三条归档的实际发现](validation/media-discovery-prewarm-2026-12-12.md)，再验多输出更新、[客户端直放与转码](validation/client-acceptance.md)、多实例权限和来源收紧 |
| 真实接入 | 一次扫码、自动归档、AI 命名质量和外部通知渠道待验。先用合成名测试，再用获准样本预演。真实改名移动须另有明确对象和动作 |
| 115 清理 | [缺失判定](api/115.md#缺失判定)缺第二账号权限对照。自动删除关闭。取得可靠证据和授权后再验宽限、预算、逐项复核与非受管文件保护 |
| 容量与长稳 | [12 月 14 日分段复测](validation/scheduled-playback-2026-12-14.md)双任务物化两窗通过，自动调度短窗 p95 增量超限 3.12 ms，全窗通过。AUD-14 未关闭，性能分析、优化与追加压测暂缓。NAS 及 6 小时、24 小时长稳待验 |

[产品方向与验收目标](roadmap.md) · [架构](architecture.md) · [验证记录](validation/README.md)
