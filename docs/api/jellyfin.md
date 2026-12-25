# Jellyfin

## 权限与版本

10.10.7 用客户端自身令牌（`api_key` 或 `Authorization: MediaBrowser Token="…"`）查 `GET /Items/{item_id}?Fields=Path,MediaSources`。正控返回条目，无库权限返回 404。Vane 要求 2xx 且 `Id` 为精确匹配的非空字符串。`GET /Items?Ids=`、追加 `UserId` 或 `/Users/{uid}/Items?Ids=` 对无权用户仍可返回条目。`/Users/{uid}/Items/{id}` 实测 404。不可照搬 [Emby 集合查询](emby.md#权限与刷新)，也不能据此推断播放或下载许可。

[12.0 发布说明](https://jellyfin.org/posts/jellyfin-release-12.0/)默认关闭旧认证（`X-Emby-Token` 等）。**2026-12-22 局域网实测（Jellyfin Server `12.4.0`）**：

- `GET /Library/MediaFolders` 发送 `X-Emby-Token` 返回 `401`；改用 `Authorization: MediaBrowser Token="<API Key>"` 返回 `200`，JSON 仍为 `Items` / `TotalRecordCount` / `StartIndex`。
- `GET /Items?Recursive=true&MediaTypes=Video&Limit=1` 发送 `Authorization: MediaBrowser Token="<API Key>"` 返回 `200` 与正常 `Items` / `TotalRecordCount`。
- `GET /Users/Me` 使用无用户身份的服务器 API Key 配合 `Authorization: MediaBrowser Token="<API Key>"` 返回 `400`（不把管理员 API Key 当作用户身份）。
- 据此，Vane 通过统一的[认证头构造](../../crates/vane-media/src/http.rs)在[连接测试](../../crates/vane-server/src/admin/servers.rs)、[媒体请求](../../crates/vane-media/src/http.rs)、[权限查询](../../crates/vane-proxy/src/proxy.rs)与[链路自检](../../crates/vane-server/src/admin/diagnostics.rs)中对 Jellyfin 统一发送 `Authorization: MediaBrowser Token="..."`（同时兼容 Jellyfin 10.10.x 与 12.x，并拒绝含引号/反斜杠/逗号/空白/控制字符的非法令牌），Emby 继续使用 `X-Emby-Token`。
- **12.4.0 尚未实机验证范围**：带真实用户令牌的 `/Users/Me` 策略矩阵、30 秒禁用缓存窗口、以及 12.4.0 Web/客户端直放与转码链路。

**2026-12-20 隔离实测（`jellyfin/jellyfin:10.10`，10.10.7，镜像 `sha256:7ae36aab...` + 真实 `vane-proxy` / `CoreSidecar` + PostgreSQL 18）。**

- **实际策略字段**：以客户端自身 `X-Emby-Token` 请求 `GET /Users/Me` 返回 200，`Id` 与 `Policy.IsDisabled`、`Policy.EnableMediaPlayback`、`Policy.EnableContentDownloading` 在 `true` / `false` 下均显式输出布尔值，未见省略。
- **分权与禁用窗口实测**：
  - 无库权限用户（`/Items/{id}` 返回 404）拒绝；可见但禁播禁下载用户播放 403、下载 403；可见禁播可下载用户播放 403、下载 302；可播禁下载用户播放 302、下载 403。
  - 将用户 `Policy.IsDisabled` 设为 `true` 后，Jellyfin 10.10.7 立即对该用户既有令牌在 `GET /Users/Me` 返回 `HTTP 401`。在默认配置（`auth_ttl=45s`、用户策略缓存上限 `30s`）下经代理实测：禁用后 `t=0s` 与 `t=28s` 仍命中 30s 策略热缓存返回 302，`t=31s` 缓存到期后立即回源并返回 401（无需等待 45s 条目可见性缓存过期）。
  - 独立 proxy 节点在数据库中停用或轮换令牌后，新取链经 Core `/internal/v1/proxy/resolve` 立即拒绝（502，无 302）；使用轮换新令牌重启节点后恢复 302。
- **未验证范围**：Jellyfin 12.4.0 用户令牌分权与播放全链路（见上文）、是否另有单条目级播放/下载限制及真实 NAS 客户端终端长时播放仍待实机验证。字段缺失仍按 fail-closed 拒绝相应直链，已签发 CDN 链接到期仍由上游决定。

## 10.10.7 容器与共享目录实测

| 场景 | 结果 |
| --- | --- |
| 服务凭据 | `POST /Auth/Keys?app=<名>` 返回 204 空体，用 `GET /Auth/Keys` 的 `Items[].AppName/AccessToken` 匹配。样本 `IsActive=false` 仍可用。`AuthenticateByName` 的用户令牌绑定 DeviceId，同设备重登后旧令牌刷库返回 401 Invalid token |
| 账号与库 | `POST /Users/New` 缺 `Content-Type: application/json` 返回 415。`Policy.EnabledFolders` 使用 `/Library/MediaFolders` 返回的库条目 Id，`VirtualFolders` 样本不带 Id |
| 流与下载 | 经 Vane 请求 `/Videos/{id}/stream`（含或不含 `Static=true`）、`/Videos/{id}/original` 和 `/Items/{id}/Download` 均单跳 302。`head_passthrough=false` 时 HEAD stream 也为 302。直接向该版本上游匿名请求 stream 返回 200 和媒体字节，Vane 无令牌播放须拒绝 |
| WebSocket 与 HLS | `/socket` 无令牌 403、有令牌 101。`master.m3u8` 缺 `PlaySessionId` 返回 400，`main.m3u8` 返回 500。带会话转码时 jellyfin-ffmpeg 能通过内部解析地址取链，Matroska 关键帧提取器的路径异常未阻止该样本转码 |

## 刷新与发现

2026-12-02 对照本机 10.10.7 OpenAPI 和隔离库，`GET /Library/MediaFolders` 读取库列表。

1. 关闭实时监控和定时全库扫描。二级子目录放入 STRM 与同名 NFO，按库刷新默认 `None` 发现路径，135 秒后仍无标题剧情。使用 `POST /Items/{id}/Refresh?metadataRefreshMode=Default&imageRefreshMode=Default&replaceAllMetadata=false&replaceAllImages=false&regenerateTrickplay=false` 后 14.1 秒读出两者，扫描任务记录不变。
2. 新空库完成初扫后放入 2 份 STRM 和 1 份 NFO，按库刷新返回 204，60 秒后仍无视频。完整扫描导入 2 条。
3. 旧版因此先用同一 API Key 查 `GET /Items?ParentId=<library_id>&Recursive=true&MediaTypes=Video&Limit=1`。仅 `TotalRecordCount=0` 且 `Items=[]` 时发送 `POST /Library/Refresh`，可能扫描其他库。失败、矛盾或超过 2 MiB 均保留按库刷新。预热查询仍限定绑定库。第三阶段取消指定库自动扩大扫描，空库未收录时由用户在服务器侧手动操作。

[双端预热对照](emby.md#双端预热对照)记录镜像、API、轨道、重复取源、HDR10 和 NFO Saver 改写风险。

## 网页播放

2026-12-03，Edge 153、Web/Server 10.10.7，经本机 8097 访问。浏览器直连 Docker 内部 `http://vane:19798/p/115/<key>.mp4` 返回 502，随即出现 `NotSupportedError`，H.264/AAC 源回退为 libx264 编码和音频复制。同期容器内解析成功返回 302。

对照 [Web 10.10.7 播放逻辑](https://github.com/jellyfin/jellyfin-web/blob/v10.10.7/src/components/playback/playbackmanager.js)，Vane 缓存原始路径，只将已识别的托管 HTTP 直播放源的客户端 `Protocol` 改为 `File`，使浏览器构造带凭据的同源 `/Videos/{id}/stream.*?Static=true`。未捕获原请求完整协商体。

- 当晚复测，客户端和内部入口各新增一次 302，转码日志维持 5 份，收到 `6864055 ms` 停止上报。同期 3 次 404 无路径可归因，未直接捕获浏览器 CDN 的 200/206。
- 2026-12-11 [arm64 固定镜像 f37852f](../validation/local-image-switch-2026-12-11.md#后续-cli-修复镜像与播放验收)的真实 Edge 网页起播和用户体验通过。混合窗口新增两份视频转码日志，不能精确归属，不能宣称全程直放。未独立验证拖动和全部终端组合。

## 12.4.0 续播对照

2026-12-23，官方 `jellyfin/jellyfin:12.4`，与 [Emby 对照](emby.md#41030-续播对照)使用相同环境、样片、进度上报和分段请求，路径不含 `/emby`。本地文件与 STRM 都能读回 120 秒进度。STRM 的 `PlaybackInfo` 返回 `Http`，本例媒体源 ID 与条目 ID 相同。

首次扫描期间，STRM 条目尚未返回时长。未指定媒体源 ID 时，首段请求返回 `206 bytes 0-24/25`，总长度与 STRM 文本相同，内容不匹配视频。请求 `bytes=65536-66047` 返回 416。随后条目显示 360 秒时长，带或不带媒体源 ID 均返回与视频匹配的 206。此次未单独控制探测时序，不能据此确定异常原因或推断 VidHub 实际表现。

### 经 Vane 代理复测

同日以 [相同的代理、模拟片源和定位方法](emby.md#经-vane-代理复测)复测受管 STRM。直连 `PlaybackInfo` 的协议为 `Http`，两个代理入口均为 `File`。停止后均读回 120 秒。直放和透明回源在 0、120、135 秒解码出的音视频帧均与本地原片匹配。临时拒绝内部解析后，Jellyfin 直连和代理回源均为 404，直放仍经 302 获得 206。恢复来源放行后回源恢复 206。此次未验证真实 VidHub。

### 真实 115 直放与续播

2026-12-23，Jellyfin 12.4.0，使用[同批次环境、授权样本及分段和解码方法](emby.md#真实-115-直放与续播)。建库期间首次经 Vane 请求 `GET /Items/{id}/PlaybackInfo` 在 30004 ms 返回 502，同一阶段的内部解析出现 302。后续同片四次协商均为 200，耗时 3730–5261 ms。观察结果与代理 30 秒等待上限相符，未单独隔离媒体探测及网络耗时，不能确定首次失败根因。

开始、进度和停止均为 204，读回与上报一致的进度，`Items/Resume?Limit=10` 列出样本。`GET /Videos/{id}/stream` 首播、续播经单次 302 后分段均获 206，续播命中直链缓存。FFmpeg 在开头与保存位置均解出音视频。这次验证未覆盖真实 VidHub 客户端。

## 指定库路径与刷新核对

2026-12-25，macOS OrbStack，断网临时容器 10.10.7、12.4.0，用户令牌。建电影库只读挂载 `/media`，`GET /Library/VirtualFolders` 返回数组，样本的 `Locations` 为 ["/media"]，字符串 `ItemId` 与 `GET /Library/MediaFolders` 的 `Items[].Id` 一致。放入指向本机不可达地址的 STRM 后按现有方言 `POST /Items/{Id}/Refresh` 返回 204。两版在约 12 秒内均未确认收录。MediaFolders 另含没有对应路径的 Playlists。12.4 启动中公共信息可能缺 Version，须等就绪。未隔离实时监控，不能归因于单次刷新。路径缺失或 ID 不一致时保留手选，不按名称猜测。此样本不验证播放。

### 既有样片用户令牌复查

2026-12-25，`vane-115-lab`，Vane `0df09cb`，Jellyfin 12.4.0。以测试账号登录，通过 Vane 查询已收录的 15 个电影 STRM 中同一既有样片。携带用户令牌（Authorization: MediaBrowser）请求 PlaybackInfo、带 Range 的 Static=true 流，片头和原进度约 1944 秒处均为 302。仅跟随预期 HTTPS 网盘域名，FFmpeg 在两个位置各解码出 24 帧画面和音频，两处摘要均不同。协商返回 6 条字幕轨。Static=false 低码率 MP4 GET 返回 200，仅读前 384 KiB，ffprobe 识别 H.264 320×180、AAC。未上报进度，回读位置不变。未覆盖实体客户端字幕切换、持续播放及跨出口。

### 第三阶段部署复测

2026-12-25 北京时间，`vane-115-lab`，Vane `657d805`，Jellyfin 12.4.0，沿用上节样片与用户令牌方法。管理页推荐的 `/media/Movies` 唯一匹配既有目标，定向刷新获受理，复查 15 个 STRM 路径均一致。Static=true 返回 302，首段 CDN Range 返回 206，前 65,536 字节范围相符。协商列出 6 条字幕轨，原进度约 1944 秒，检查后未变化。FFmpeg 默认读取未能完成片头解码，一次报告在 3,395,941 字节处提前结束。仅在探测客户端改用 4 MiB 分段和持久连接、读取超时调至 15 秒后，片头和原进度均解码出 24 帧视频及音频，摘要不同。恢复默认参数后仍失败。两次 Static=false 低码率 MP4 均返回 500，Vane 各记录一次转码警告，Jellyfin 的两份 FFmpeg 日志均含 HTTP 403、提前断流和转换失败。未定位拒绝来源，未改服务配置。分段对照不能证明默认播放或转码可用，也无法据此归因于版本变化。未测试实体客户端交互和字幕切换。

### 停止播放与转码回收

2026-12-25，Jellyfin 12.4.0，取消使用 `DELETE /Videos/ActiveEncodings`。正常停止后直连约 2.3 秒、代理约 2.0 秒退出，单独取消分别约 0.5、0.4 秒。只断连接且未上报开始时分别约 11.0、10.9 秒自动退出，转码状态可短暂滞留。清理并发干扰后，默认参数片头及续播均正常，低码率 MP4 恢复 200。 详见[双端验证方法与边界](../validation/README.md#播放释放与并发取源)。

### 第五阶段媒体库只读核对

2026-12-25，`vane-115-lab`，Vane `fe9dfd8`，Jellyfin 12.4.0。直连测试实例 `GET /Items?Recursive=true&MediaTypes=Video&Fields=Path,RunTimeTicks&Limit=100`，按完整路径匹配全部 15 个受管 STRM。仅 1 条返回非零时长。单独请求 Path 和显式追加 RunTimeTicks 时结果一致。未取得升级前的同口径时长基线，不能据此推断升级回归或播放失败。会话检查使用 X-Emby-Token 返回 401，按该版本约定改用 MediaBrowser 授权头后返回 200。未触发刷新、探测或播放。

### 整体验收分段直放

2026-12-25，OrbStack 上的 Jellyfin 12.4.0、Vane `da27699`。在 [Emby 对照](emby.md#整体验收分段直放)结束后，用独立的 MediaBrowser 用户令牌请求 10034 的 `GET /Videos/{id}/stream?Static=true`。同片片头及偏移 1 MiB 处各 64 KiB，入口分别在 187、10 ms 返回 302。跟随一次跳转均为 206，含读取耗时 884、619 ms。范围、长度和内容与对照一致。续播点未变，退出本次会话返回 204。未并发读取，未请求 PlaybackInfo、转码或上报进度。
