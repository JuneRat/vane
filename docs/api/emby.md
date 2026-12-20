# Emby 4.9.5 与媒体预热对照

## 权限与刷新

用客户端自身令牌（查询 `api_key` 或 `Authorization: MediaBrowser Token="…"`）请求 `GET /emby/Items?Ids={item_id}&Fields=Path,MediaSources`。实测受限用户查无权库仍为 HTTP 200，`TotalRecordCount=0`，可见库为 1。Vane 只接受计数 1、`Items` 恰有一项且 ID 精确匹配。`Item.Path` 用于定位 STRM，`MediaSources[].Path` 用于关联解析地址。客户端自报 `UserId` 可改变求值用户，不接受它作为身份证明。

- 无权用户请求 `/Users/{userId}/Items/{id}`、GET/POST `/Items/{id}/PlaybackInfo`、`/Videos/{id}/stream` 或 `/Videos/{id}/master.m3u8` 仍可能取得媒体源或播放列表。这些响应不能作为权限依据。
- 该版本裸 `GET /Items/{id}` 对管理员也返回 404，未提供 `/Items/{id}/Download`、`/Items/{id}/File`。条目可见性不证明独立播放或下载许可。
- 按库使用 `POST /emby/Items/{id}/Refresh?Recursive=true`，未指定库用 `POST /emby/Library/Refresh`。2026-12-02 空库联动实测递归刷新导入 2 条 STRM。另见 [Jellyfin 空库差异](jellyfin.md#刷新与发现)。

**2026-12-20 隔离实测（`emby/embyserver:4.9.5.0`，镜像 `sha256:734a6f03...` + 真实 `vane-proxy` / `CoreSidecar` + PostgreSQL 18）。**

- **端点差异（重要）**：Emby 4.9.5.0 **不提供** `/emby/Users/Me`（请求 `/emby/Users/Me` 或 `/Users/Me` 均命中 `/Users/{Id}` 并返回 `HTTP 500 Unrecognized Guid format.`）。Vane 对 Emby 采用严格两步策略校验：
  1. 以客户端 `X-Emby-Token` 与进程随机密钥按令牌派生的 `X-Emby-Authorization: MediaBrowser Client="Vane", Device="Vane", DeviceId="{tag}", Version="1"` 请求 `GET /emby/Sessions?DeviceId={tag}`，要求仅返回 1 条且 `DeviceId` 精确匹配的会话并提取权威 `UserId`（实测不污染 `/emby/Devices`；无用户身份的服务器 API Key 会话 `UserId=null`，代理直接返回 403 拒绝）；
  2. 以同一 `X-Emby-Token` 请求 `GET /emby/Users/{user_id}`，核对返回 `Id == user_id` 与 `Policy`。
- **实际策略字段**：实测 `Policy.IsDisabled`、`Policy.EnableMediaPlayback`、`Policy.EnableContentDownloading` 在 `true` / `false` 下均显式输出布尔值，未见省略。
- **分权与禁用窗口实测**：
  - 无库权限用户（`TotalRecordCount=0`）拒绝（404）；可见但禁播禁下载用户播放 403、下载 403；可见禁播可下载用户播放 403、下载 302；可播禁下载用户播放 302、下载 403。
  - 将用户 `Policy.IsDisabled` 设为 `true` 后，Emby 立即对该用户既有令牌在 `/emby/Sessions`、`/emby/Users/{id}` 与 `/emby/Items?Ids=` 返回 `HTTP 401`。在默认配置（`auth_ttl=45s`、用户策略缓存上限 `30s`）下经代理实测：禁用后 `t=0s` 与 `t=28s` 仍命中 30s 策略热缓存返回 302，`t=31s` 缓存到期后立即回源并返回 401（无需等待 45s 条目可见性缓存过期）。
  - 独立 proxy 节点在数据库中停用或轮换令牌后，即使 proxy 热缓存未过期，新取链经 Core `/internal/v1/proxy/resolve` 立即被拒（502，无 302）；使用轮换新令牌重启节点后恢复 302。
- **未验证范围**：尚未验证是否另有单条目级播放/下载限制、其他 Emby 主版本，以及真实 NAS 外网反代与终端播放器长时拖动。字段缺失仍按 fail-closed 拒绝相应直链，已签发 CDN 链接到期仍由上游决定。

## 双端预热对照

2026-12-02，Emby 4.9.5.0 与 Jellyfin 10.10.7。隔离空库，目录可写。3 秒、713634 字节 H.264/AAC 三轨 MP4 通过一次 302 提供 Range。导入时源站返回 503，启用后对照刷新、探测和停源重启。

| 镜像引用 | 实测版本 / 镜像 ID |
| --- | --- |
| `jellyfin/jellyfin:10.10` | 10.10.7 / `sha256:7ae36aab93ef9b6aaff02b37f8bb23df84bb2d7a3f6054ec8fc466072a648ce2` |
| `emby/embyserver:4.9.5.0` | 4.9.5.0 / `sha256:734a6f03c7c783a9e566b08d09a2b6376f41229ff29f032a7e00302e0be98f8a` |
| `python:3.13-alpine` | `sha256:2d9aefe2fef018a7eb2c13064c89c71929800fd2e5dccdbf52ea5da5bb8d929a` |

实验调用直接发往媒体服务器，两端采用相同相对端点，Emby 基址追加 `/emby`，Jellyfin 无此前缀。鉴权令牌放在 `X-Emby-Token` 请求头，初轮以下 POST 的请求体均为 `{}`。真实链路补验另外验证服务器 API Key 不带 `UserId` 也能完成同样的 36 轨预热，正式工作器使用此方式，并在请求体显式指定 `MediaSourceId`：

```text
POST /Items/{item_id}/Refresh?Recursive=false
POST /Items/{item_id}/PlaybackInfo?UserId={user_id}
GET  /Users/{user_id}/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path,Overview,MediaStreams,MediaSources
```

中断前的初轮实验还曾给 Emby 单条刷新传入 `MetadataRefreshMode=Default&ImageRefreshMode=None&ReplaceAllMetadata=false&ReplaceAllImages=false&RegenerateTrickplay=false`，收到 400，未逐参数定位原因。本轮使用上述最小刷新请求完成对照，不将 Jellyfin 的刷新参数组合推定为 Emby 通用契约。

表中的源站请求数包含 302 入口和样片文件请求，两次 GET 对应一次探测链路。

| 阶段 | Jellyfin：已保存轨道 / 新源站请求 | Emby：已保存轨道 / 新源站请求 |
| --- | --- | --- |
| 初次导入，源站不可用 | 0 / 0 | 0 / 0 |
| 启用源站后的空闲对照（5 秒） | 0 / 0 | 0 / 0 |
| 单条刷新后（20 秒） | 0 / 0 | 0 / 0 |
| 首次 `PlaybackInfo` | 3 / 2 | 3 / 2 |
| 紧接着重复 `PlaybackInfo` | 3 / 2 | 3 / 0 |
| 重启后读取条目，源站不可用 | 3 / 0 | 3 / 0 |

两端均精确返回视频编码、640×360 分辨率及两条音轨的 AAC 编码、`eng` / `jpn` 语言、2 / 1 声道和 48,000 / 44,100 Hz 采样率。所有阶段的标题、剧情保持一致，NFO 与 STRM 的 SHA-256、修改时间均未变化，NFO 原有 XML 注释也按原字节保留。

首轮两次 GET 均带 `Range: bytes=0-`，不可推算大文件读取量。重复调用在 Jellyfin 会再次读源。

### 真实 115 样本

复用已授权的 `/vane-e2e` 测试任务，复制其 19,676,281,882 字节 MKV 对应的 STRM 和原始 NFO 到两个新建空库。STRM 内容不变，直接指向验收 Vane 的 `:19798/p/115/...`。对临时媒体服务器直接调用 `PlaybackInfo`，不经过 `:8097`。

Emby 4.9.5.0 与 Jellyfin 10.10.7 均由空轨道补齐 36 条：1 条 HEVC 3840×1604 视频、3 条 48 kHz 六声道音轨（英语 E-AC-3、两条中文 AC-3）及 32 条字幕轨。原始 NFO 与 STRM 的 SHA-256 和修改时间、媒体库标题剧情全部保持，重启各自临时服务器后再次读取仍为 36 条。每端的 Vane 指标增量均为 1 次成功 `download_url`、1 次 `P2_BACKGROUND` 放行、3 次内部 302（含 2 次缓存命中），没有 P0 放行或 Lavf 提权。Jellyfin 首次访问另触发一次成功凭据刷新。临时容器与副本已清理，原同步产物未修改。

同日 PostgreSQL 18 和独立 Vane 联动。真实同步 2 个 STRM、1 个 NFO，修正空库发现后每端各自动刷新一次，导入两条，初始均为空轨道。5 秒 Cron、60 秒探测间隔、每轮上限 10。

| 检查 | 同实例实测结果 |
| --- | --- |
| 真实认证播放 | 两端经 `:8097` 返回 302，分别以相同 UA 从 CDN 读取 1024 字节，返回 206。累计 4 次 P0 准入及 4 次 Lavf 提权 |
| 活跃播放让步 | 定时预热为 `WAITING`、`checked=0`，观察 12 秒没有 `PlaybackInfo` POST |
| 等待状态重启 | 仅重启临时 Vane，状态和 `next_run_at` 完全相同，没有提前探测 |
| 已探测、未写回时崩溃 | Jellyfin 已保存当前条目的 11 轨，观察器暂缓 POST 回复，Vane 检查点仍为正在探测。强制终止并启动 Vane 后，检查点和期限完整保留，期限前观察 12 秒无新增 POST |
| 恢复后完成首轮 | `COMPLETED`，`checked=4/warmed=3/skipped=1/failed=0`，崩溃前已完成的源全程只探测 1 次 |
| 两端保存结果 | 每端两个条目分别保存 11 轨和 36 轨，每端累计 2 次探测，标题与剧情保持 |
| 下一轮与停止 | 下一轮 `checked=4/warmed=0/skipped=4`，没有新增探测，关闭后 `next_run_at=NULL`，再观察 12 秒状态不变 |
| 文件保留 | 全部 2 个 STRM 和 1 个 NFO 的 SHA-256、纳秒修改时间保持，原验收同步产物未修改 |

### HDR10 与 NFO Saver

2026-12-03 同镜像，6 个独立空库验证 SDR、10-bit HEVC HDR10 和 NFO Saver。以下字段在首次、独立查询、重复请求及重启后保持。SDR 无须 HDR 字段。

| 字段 | Jellyfin 10.10.7 | Emby 4.9.5.0 |
| --- | --- | --- |
| `VideoRange` | `HDR` | `HDR 10` |
| `VideoRangeType` | `HDR10` | 未提供 |
| `ColorSpace` | `bt2020nc` | `bt2020nc` |
| `ColorTransfer` | `smpte2084` | `smpte2084` |
| `ColorPrimaries` | `bt2020` | `bt2020` |
| `BitDepth` | `10` | `10` |

保存器场景使用 SDR 样片，在默认导入、空闲及刷新对照之后，通过 `GET /Library/VirtualFolders` 读取库配置，再调用 `POST /Library/VirtualFolders/LibraryOptions`，将对应库的 `LibraryOptions.MetadataSavers` 显式设为 `["Nfo"]` 并读回确认。媒体目录可写，避免只读权限掩盖改写。启用后、PlaybackInfo 前，两端 NFO 的 SHA-256、纳秒 mtime、XML 注释均保持，首次 PlaybackInfo 后，两端 SHA-256 与 mtime 均变化，原有注释消失。重复请求后内容保持为新 NFO（Jellyfin mtime 可再次变化），重启后保持改写结果。所有阶段标题剧情和 STRM 字节、纳秒 mtime 均保持。未启用保存器的 SDR/HDR10 场景则 NFO 全程保持。

[隔离探针](../../deploy/tests/mediainfo_probe.py)使用本地镜像和临时网络。另见 [2026-12-12 真实发现核查](../validation/media-discovery-prewarm-2026-12-12.md)。这些样本不能代替当前候选版的 NAS 播放验收。
