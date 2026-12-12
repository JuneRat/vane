# 三文件媒体发现与现有预热核查

日期：2026-12-12，时间为北京时间。接续[三文件真实归档](organizer-live-handoff-2026-12-12.md)，关联[媒体集成](../media-integration.md)、[预热契约](../mediainfo-prewarm.md)。本批仅查询原 PostgreSQL、Jellyfin 和 NAS Emby，不重新归档、刷新、探测或播放，不修改业务状态和配置。

## 原绑定与发现结果

02:01 起核查原 `e2e` 任务 `01a22d40-074e-72f6-a9c1-09e11fa5891b`。本地根 `/media`，两实例均使用 `/media/strm/vane-e2e` → `/media` 的路径映射。读取绑定库的完整视频页、媒体源及实际库位置，分别检查条目路径和 STRM 内容；没有按标题相同推断身份。

| 实例 | 版本与原绑定库 | 三文件结果 |
| --- | --- | --- |
| Jellyfin `jf-e2e` | 10.10.7；`d75fd2acf367f972b0cfb8109863777c` | 16 个视频条目；三个新条目各有唯一精确路径、唯一媒体源，源内容与对应 STRM 一致 |
| NAS Emby `nas-emby` | 4.9.5.0；`3283`（`vane-e2e3`） | 2 个旧视频；三个新条目的精确路径和媒体源匹配数均为 0 |

| 新受管 STRM | Jellyfin 条目 ID | 路径 / 源匹配数 |
| --- | --- | --- |
| `/media/HND-723/HND-723.strm` | `e5ea509e6bab35787fa4c12d8e76fefb` | 1 / 1 |
| `/media/IPZZ-266/IPZZ-266.strm` | `e8b9847df2034dbef307a2f492861914` | 1 / 1 |
| `/media/START-257/START-257.strm` | `d72b502e0ca6a3d526f2eb9fda096854` | 1 / 1 |

Jellyfin 的路径分别为 `/media/strm/vane-e2e/<名称>/<名称>.strm`，各只有一个媒体源；没有本批重复或错误映射。16 个视频条目对应 16 份 STRM，17 条 Vane 登记还包括原元数据记录，不能直接用登记总数判断媒体条目缺失。

## NAS Emby 缺项定位与依赖

原绑定库的 `Locations` 正是 `/media/strm/vane-e2e`，与既有映射一致。通过只读 `GET /emby/Environment/DirectoryContents` 列举该目录，实际只有旧 Movie STRM/NFO 和 `.smbdelete*` 残留，没有三个新子目录。没有触碰或清理这些非本批文件。

另在不指定 ParentId 的视频名称查询中，HND-723、IPZZ-266 均为 0 项；START-257 返回旧条目 `2621`，路径为 `/media/strm/X/Japan/START-257/START-257.strm`，其媒体源也不对应新登记的播放键。该项属于另一媒体库，不能作为本批归档被发现的证据，也不据此删除或合并。

缺口是 NAS 没有读取到本地 Vane 生成的三份产物。路径映射只转换媒体方路径，不复制文件；已受理扫描无法发现物理目录中不存在的文件。本批没有发现需要改动扫描协议、绑定或映射的生产缺陷，没有重复触发刷新。

后续依赖：提供 NAS 可读取的同一受管根，或明确三份 STRM 的传送方式、实际受管目标和操作范围。届时先核对既有文件与字节保护，再按正常刷新/发现链路验收；不得将其他库同名条目算作完成。保留 NAS Emby、原节点授权和两台实例绑定，不另设文件同步模块，不擅自切换 NAS 存储。

2026-12-12 用户后续确认：NAS Emby 的媒体库未包含产物目录。这解释本批未发现结果，归属媒体库部署配置，不列为 Vane 功能开发缺口。上述原 API/目录观察保留其当时范围；此确认来自用户反馈，未新增配置修改或扫描实测，尚无纳入产物目录后的发现和播放结论。后续先核对实际媒体库目录范围，文件传送是否需要另按实际部署确定。

## 刷新、发现和播放分别结算

两实例最近刷新仍为 `accepted`、`generation=settled_generation`，没有发送标记；`covered_before` 分别为 01:42:17.962285 和 01:42:19.979466，晚于三条 organizer 运行全部完成。原刷新证据继续有效。

本批新增结论为 Jellyfin 三项已发现、NAS Emby 三项未发现且目录缺少产物。没有发起 `PlaybackInfo`、取链、CDN 请求或客户端播放；此前用户确认的播放实测保留原样本范围，不扩展为这三个新条目或 NAS Emby 可播放。

## 现有预热

原任务 GET 状态与持久行一致：定时 `enabled=false`、自动 `auto_new=false`、`manual_requested=false`、`automatic_pending=0`、状态 `IDLE`；checked/warmed/skipped/failed/retries 均为 0，next_run_at、起止时间和 message 为空。`prewarm_targets` 为 0 行。

因此没有发现等待、预热阻塞、错误结算或重复派发；关闭自动预热不会因入库和刷新而自动建意向。Jellyfin 三个新媒体源的 `MediaStreams` 均为空，是尚未探测的事实，不是预热成功。NAS 三项尚未发现，不能读取其对应轨道。本批没有擅自启用定时/自动预热或手动触发探测。

## 保护与证据范围

02:11 的保护复核通过：原 14 条媒体的身份、路径、类别、大小、SHA1 和 missing_scans 保持，全部原文件 SHA256 及三份新 STRM 字节保持，两台媒体实例完整配置与绑定保持。运行仍为 `f5b047a` 固定镜像 `sha256:a24a852cd103263b4c949438da1d26e68ef8b418a28fda137954a99a7a5b0a55`，健康且 `held=false`，整理写开关关闭，实际 Open115 自动 unlink 继续关闭，总登记 17 条。

本批纯文档的 211 个本地链接、43 个章节锚点及 `git diff --check` 通过；不为这次只读核查运行 Cargo 门禁。后续隔离测试增量另行验证和提交。

本轮隔离测试及提交后，02:21 再次只读复核上述原 14 条事实/字节、三份 STRM、两实例配置/绑定与固定镜像全部保持，原 PostgreSQL 和 Jellyfin 容器 ID 保持，Vane 健康且 `held=false`、整理写开关关闭；本批临时 PostgreSQL 容器已清理。该收尾保护核验不新增媒体发现、预热或播放结论。

脚本强制 PostgreSQL `default_transaction_read_only=on`；媒体 API 仅 GET，凭据在内存与管道内使用。私密原响应、目录列表、配置、状态和脱敏报告在 gitignored `target/media-discovery-20261212/`，不提交凭据、签名地址或原始上游错误。本批不代表完整 R3、真实多 proxy 客户端、自动清理或容量验收。
