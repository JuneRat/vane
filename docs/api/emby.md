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

## 4.10.3.0 续播对照

2026-12-23，macOS arm64、OrbStack、官方 `emby/embyserver:4.10.3.0`。隔离内网的两个库分别收录 360 秒 H.264/AAC MP4 和经模拟 HTTP 302 指向同一文件的 STRM。通过 `/emby/Sessions/Playing`、`Progress`、`Stopped` 上报，读取用户条目时两者的 `PlaybackPositionTicks` 均为 `1200000000`（120 秒）。

STRM 的 `PlaybackInfo` 返回 `Http`，媒体源 ID 与条目 ID 不同。向 `GET /emby/Videos/{id}/stream` 发送 `Static=true`、`StartTimeTicks=1200000000`，分别带或不带该媒体源 ID 请求 `Range: bytes=65536-66047`，均返回 206 且 512 字节与原文件相同。源站记录显示跳转前后 Range 一致。这里的字节偏移只用于验证分段读取，未验证播放器能否定位到指定时间。未使用 VidHub、Vane 代理、115 或真实 NAS。另见 [Jellyfin 对照](jellyfin.md#1240-续播对照)。

### 经 Vane 代理复测

同日用 `539ae5a` 的 [vane-proxy](../../crates/vane-proxy/src/proxy.rs) 和同一 MP4 新建受管 STRM。直放和透明回源分别使用独立代理实例，内部入口按隔离网段放行，替换 `LinkResolver` 以指向模拟 HTTP 片源。使用测试用户，未接入真实 115、服务端直链缓存、VidHub 或目标 NAS。

- 直连、代理直放与透明回源上报停止后，都能读回 120 秒。固定 `Static=true`、媒体源 ID 和续播时间，不发 Range 时最终均为 200，前 512 字节匹配文件开头。指定两个不同偏移时均为 206 且字节正确。直放先收到一次 302。
- 给 FFmpeg 的请求保留 120 秒起点参数，分别不跳过开头、定位至 120 秒、再定位至 135 秒。对两个代理入口各取 2 秒解码，逐帧对照本地文件同一位置的 48 个视频帧和 94 个音频帧，均一致。单传时间参数不能替代客户端定位。本实验未模拟播放器内部状态或连续拖动时的连接复用。
- 将内部解析白名单暂时清空，Vane 内部入口记录 `resolver_scope` 404，Emby 直连和代理透明回源都返回 500，代理日志为 `action=origin reason=playback_policy`。同期直放可经 302 获得 206。恢复放行后回源恢复 206。单凭外层 500 无法确定是否为来源拒绝，应对照同时间窗的内部取链和媒体服务器日志。

### 真实 115 直放与续播

2026-12-23，macOS arm64、OrbStack、Vane `b81c740`、PostgreSQL 18.7、Emby 4.10.3.0 与 [Jellyfin 12.4.0](jellyfin.md#真实-115-直放与续播)。本批次仅授权读取指定电影目录。手动完整扫描生成 15 个 STRM，失败目录、写入错误和删除均为 0。两端只读挂载同一输出目录，各收录 15 部，检查时各有 1 部显示时长。以下只测这一部，不推断其他影片可播。

- 使用本地用户和模拟播放器 UA，通过代理请求 `GET /emby/Items/{id}/PlaybackInfo`，首次 200 用时 4379 ms，后续 4–8 ms。通过开始、进度和停止接口上报片长的 20%，均返回 204。用户条目读回 `19444160000` ticks。`Items/Resume?Limit=10` 未列出样本，加上 `MediaTypes=Video` 则列出。
- `GET /emby/Videos/{id}/stream` 携带 `Static=true`、媒体源 ID、会话 ID 与起点 0 或上述保存值。续播命中直链缓存。开头和偏移 1 MiB 各请求 64 KiB，均为单次 302，向 HTTPS 115 CDN 只传原 UA 与 Range，均获 206，范围和长度符合请求。第二个偏移仅验证分段读取，不代表时间定位。
- 另用 Jellyfin 容器中的 FFmpeg 对直链分别从开头和 1944.416 秒定位解码，各取一秒，都有 24 个视频帧及音频输出，两处音视频帧摘要均不同。未使用真实 VidHub，未验证其跳转后是否保留 Range、实际起播时间或音画同步，未测试本批次真实源强制回源，未接触目标 NAS。

### VidHub 实机续播对照

2026-12-23，同一台本地 Emby、Vane `b81c740` 和 115 测试库，用户在 VidHub 经 Emby 代理实测。以下数据来自 Vane 临时诊断和本地用户条目。未记录直链、凭据或完整 UA。三部样本均为 MKV、HEVC Main 10、3840 宽、约 23.976 fps。

| 样本 | 退出上报位置（秒） | 下次开始位置（秒） | 停止至流请求 | 流入口响应 | 用户观察 |
| --- | ---: | ---: | ---: | --- | --- |
| A，已播过 | 4336.408 | 4336.554 | 3.270 秒 | 缓存命中，302，4 ms | 正常，有进度和停止上报 |
| B，首次播放后 | 1155.845 | 1155.976 | 1.461 秒 | 缓存命中，302，8 ms | 卡住，仅见开始上报 |
| C，首次播放后 | 1064.712 | 1064.905 | 1.967 秒 | 缓存命中，302，7 ms | 卡住，仅见开始上报 |

- 三者续播均为 `POST PlaybackInfo` 起点 0、HTTP 200，换用新播放会话，入口 `GET stream` 携带 `Range: bytes=0-`，开始上报返回 204。B、C 首播协商期间均观察到同片源内部探测，A 之前已有时长。正常与异常的入口特征无法单独判定原因。
- B、C 在卡住后再次读取 Emby 条目，保存位置分别约 1215.976 和 1123.908 秒，比开始上报多约 60 秒。未捕获该段进度上报，不能由此推断真实播放时长或更新机制。
- 独立测试 UA 通过同一代理对 B、C 分别两次取链，跨会话各复用同一地址。读取文件头、重复读头和从文件约 1/6 处读取均为 206，偏移正确，各读 64 KiB。FFmpeg 初次测试误用不同 UA，均为 403。修正为与取链一致的 UA 后，在两个上报起点各定位解码一秒，均得到 24 个视频帧及音频。该对照未修改用户进度，无法观测实际 VidHub 在 302 之后向 CDN 发送的 UA、Range、响应或解码状态。

#### 同片重试和首次媒体探测

同日，B、C 距首次卡顿约 5 分 26 秒、4 分 40 秒后再次续播均正常。两次仍命中 Vane 直链缓存，入口分别在 12 ms、10 ms 返回 302，随后都有开始、进度和停止上报。恢复播放时起点接近先前观察到的 Emby 保存值，比卡住时的起点晚约一分钟。不能据此证明原位置可在 VidHub 成功起播。

新样本 D 首次协商 2213 ms，期间同片源有三次内部解析。首次播放正常，拖动后停止位置 1521.408 秒。1.844 秒后开始下一次流请求。随后约 31 秒内共观察到三组协商、流请求和开始上报，三组的会话标记不同，均为缓存命中，302 用时 3、7、9 ms，开始位置均为 1521.883 秒，未见进度或停止上报。用户反馈续播卡住，无法由记录区分手动重试与播放器自动重试。最后一次开始约 51 秒后 Emby 仍报告播放会话，随后会话结束，用户条目最终位置为 1580.883 秒，增加约 59 秒。

B、C、D 首播协商都有内部媒体探测，首轮卡住前均有从片头向后拖动。A 曾由独立测试客户端探测和写入进度，因而不能单独区分首次媒体探测、客户端状态和退出时机。为减少变量，另选样本 E，经代理仅请求一次播放信息，Emby 条目时长由缺失变为 6007.296 秒，播放次数和进度仍为零。未启用全库自动预热。

用户确认 E 首次续播正常，之后两次尝试提示网络错误。预探测后的新一轮诊断中，首播协商耗时 14 ms，停止上报 1219.554 秒。1.412 秒后续播流请求命中缓存，302 用时 3 ms，随后开始上报 1219.797 秒、进度和停止上报 1222.471 秒。此后同条目连续三组会话标记，每组均出现两次 `bytes=0-`、302 和一次位置为 0 的进度上报，无开始或停止上报。查询 E 的用户条目时保存位置为 0。仅凭入口记录无法判定是客户端主动重置、切换播放方式或 CDN 取流失败。

用户报告的两次错误与后续三组会话标记不能逐一对应，可能包含自动重试。此阶段没有开始上报，与 B、C、D 卡住时已上报开始不同。[独立客户端分段对照](115.md#缓存直链短时拒绝对照)观察到 403 后恢复，但未抓取 VidHub 所用的直链及其响应。单个预探测样本不足以证明预热能解决卡顿。

#### VidHub 随机分组续播试验

2026-12-23，同一隔离环境。剩余 10 部无时长、未播放、无进度的受管影片随机分为两组，分组仅保存在本机。对其中 5 部逐一经代理请求一次 `GET /emby/Items/{id}/PlaybackInfo`，独立读取用户条目确认 5 部均有正时长、视频和音频编码，播放次数和进度仍为零。其余 5 部仅通过列表确认仍无时长且未播放。未改变 302 策略与直链缓存。

17:55:10 至 18:00:45，VidHub 经本地 Emby 4.10.3.0、Vane `b81c740` 交替测试两组。诊断共 127 条，容量 200 条。每片各一次首播与一次续播，首播均从 0 开始、拖动、退出。以匿名条目、会话和片源标记串联请求，通过 Emby 用户条目的保存位置与分组片单交叉核对。以续播开始后有进度推进及停止上报作为正常代理指标，未直接记录播放器画面或声音。

| 观测项 | 预探测 5 部 | 未预探测 5 部 |
| --- | ---: | ---: |
| 首播 PlaybackInfo 耗时中位数（范围） | 11 ms（6–13） | 1858 ms（1403–2753） |
| 首播协商期间内部解析 | 每片 0 次 | 每片 3 次 |
| 停止上报至下一流请求间隔中位数 | 1321 ms | 1269 ms |
| 续播 PlaybackInfo 耗时中位数 | 12 ms | 9 ms |
| 续播流请求命中直链缓存、302 耗时中位数 | 5/5，3 ms | 5/5，3 ms |
| 续播开始后有进度推进及停止上报 | 5/5 | 0/5 |
| 续播只有开始上报 | 0/5 | 5/5 |

全部 20 次协商均为 200、起点参数 0，流入口均为 `bytes=0-`、302，首播均新取链。10 次续播开始上报位置与此前停止位置相差均小于 0.8 秒。预探测组最终保存位置与停止上报一致。未预探测组最终保存位置比续播开始上报多 59.003–59.006 秒。最后一片在 18:01:45 仍接近首播停止位置，18:02:02 复查已出现同样偏移，其间无新诊断事件。

本轮结果支持优先预探测缺轨的新增 STRM。两组使用不同影片，播放顺序交替，未做同片交叉试验。探测还会触发内部取链，不能单独归因于时长、轨道、播放器缓存或 CDN 状态。该试验没有验证预热能避免网络错误。

## 指定库路径与刷新核对

2026-12-25，macOS OrbStack，断网临时容器 4.9.5.0、4.10.3.0，用户令牌。建电影库只读挂载 `/media`，`GET /emby/Library/VirtualFolders` 返回数组，样本的 `Locations` 为 ["/media"]，字符串 `ItemId` 与 `GET /emby/Library/MediaFolders` 的 `Items[].Id` 一致。放入指向本机不可达地址的 STRM 后按现有方言 `POST /emby/Items/{Id}/Refresh` 返回 204。两版首次查询均能查到样片。未隔离实时监控，不能归因于单次刷新。路径缺失或 ID 不一致时保留手选，不按名称猜测。此样本不验证播放。

### 既有样片用户令牌复查

2026-12-25，`vane-115-lab`，Vane `0df09cb`，Emby 4.10.3.0。以测试账号登录，通过 Vane 查询已收录的 15 个电影 STRM 中同一既有样片。携带用户令牌（X-Emby-Token）请求 PlaybackInfo、带 Range 的 Static=true 流，片头和原进度约 5810 秒处均为 302。仅跟随预期 HTTPS 网盘域名，FFmpeg 在两个位置各解码出 24 帧画面和音频，两处摘要均不同。协商返回 6 条字幕轨。Static=false 低码率 MP4 GET 返回 200，仅读前 384 KiB，ffprobe 识别 H.264 320×180、AAC。未上报进度，回读位置不变。未覆盖实体客户端字幕切换、持续播放及跨出口。

### 第三阶段部署复测

2026-12-25 北京时间，`vane-115-lab`，Vane `657d805`，Emby 4.10.3.0，沿用上节样片与用户令牌方法。管理页推荐的 `/media/Movies` 唯一匹配既有目标，定向刷新获受理，复查 15 个 STRM 路径均一致。Static=true 返回 302，首段 CDN Range 返回 206，前 65,536 字节范围相符。协商列出 6 条字幕轨，原进度约 5810 秒，检查后未变化。默认读取在片头、原进度均解码出 24 帧视频及音频，摘要不同。Static=false 低码率 MP4 返回 200，取前 384 KiB 确认 H.264 320×180 和 AAC。未测试实体客户端交互和字幕切换。

### 停止播放与转码回收

2026-12-25，Emby 4.10.3.0，取消使用 `POST /emby/Videos/ActiveEncodings/Delete`。正常停止后直连和代理约 1.2 秒退出，单独取消均约 0.4 秒退出。只断连接且未上报开始时，直连 17.6 秒、代理 17.3 秒后仍运行，按本次设备与播放标识定向取消成功。早前两个断连样本在服务器记录停止后仍留有进程，核实唯一输出路径后手动终止。 详见[双端验证方法与边界](../validation/README.md#播放释放与并发取源)。

### 第五阶段媒体库只读核对

2026-12-25，`vane-115-lab`，Vane `fe9dfd8`，Emby 4.10.3.0。直连测试实例 `GET /emby/Items?Recursive=true&MediaTypes=Video&Fields=Path,RunTimeTicks&Limit=100`，按完整路径匹配全部 15 个受管 STRM。15 条均返回非零时长。未触发刷新、探测或播放。

### 整体验收分段直放

2026-12-25，OrbStack 上的 Emby 4.10.3.0、Vane `da27699`。用临时用户会话按既有 STRM 路径唯一定位条目，串行请求代理端口 10033 的 `GET /emby/Videos/{id}/stream?Static=true`。片头和偏移 1 MiB 各取 64 KiB。入口分别在 228、12 ms 返回 302。只向核对过的 115 HTTPS 地址转发同一 UA 与 Range，不转发用户凭据。两次均为 206，范围和长度正确，含读取分别耗时 854、456 ms。与 [Jellyfin 同片对照](jellyfin.md#整体验收分段直放)字节一致。续播点未变，退出本次会话返回 204。单次分段取样不衡量客户端解码、连续播放或转码。
