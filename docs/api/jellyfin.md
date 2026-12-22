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
3. 因此先用同一 API Key 查 `GET /Items?ParentId=<library_id>&Recursive=true&MediaTypes=Video&Limit=1`。仅 `TotalRecordCount=0` 且 `Items=[]` 时发送 `POST /Library/Refresh`，可能扫描其他库。失败、矛盾或超过 2 MiB 均保留按库刷新。预热查询仍限定绑定库。

[双端预热对照](emby.md#双端预热对照)记录镜像、API、轨道、重复取源、HDR10 和 NFO Saver 改写风险。

## 网页播放

2026-12-03，Edge 153、Web/Server 10.10.7，经本机 8097 访问。浏览器直连 Docker 内部 `http://vane:19798/p/115/<key>.mp4` 返回 502，随即出现 `NotSupportedError`，H.264/AAC 源回退为 libx264 编码和音频复制。同期容器内解析成功返回 302。

对照 [Web 10.10.7 播放逻辑](https://github.com/jellyfin/jellyfin-web/blob/v10.10.7/src/components/playback/playbackmanager.js)，Vane 缓存原始路径，只将已识别的托管 HTTP 直播放源的客户端 `Protocol` 改为 `File`，使浏览器构造带凭据的同源 `/Videos/{id}/stream.*?Static=true`。未捕获原请求完整协商体。

- 当晚复测，客户端和内部入口各新增一次 302，转码日志维持 5 份，收到 `6864055 ms` 停止上报。同期 3 次 404 无路径可归因，未直接捕获浏览器 CDN 的 200/206。
- 2026-12-11 [arm64 固定镜像 f37852f](../validation/local-image-switch-2026-12-11.md#后续-cli-修复镜像与播放验收)的真实 Edge 网页起播和用户体验通过。混合窗口新增两份视频转码日志，不能精确归属，不能宣称全程直放。未独立验证拖动和全部终端组合。
