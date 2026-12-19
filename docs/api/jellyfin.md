# Jellyfin

## 权限与版本

10.10.7 用客户端自身令牌（`api_key` 或 `Authorization: MediaBrowser Token="…"`）查 `GET /Items/{item_id}?Fields=Path,MediaSources`。正控返回条目，无库权限返回 404。Vane 要求 2xx 且 `Id` 为精确匹配的非空字符串。`GET /Items?Ids=`、追加 `UserId` 或 `/Users/{uid}/Items?Ids=` 对无权用户仍可返回条目。`/Users/{uid}/Items/{id}` 实测 404。不可照搬 [Emby 集合查询](emby.md#权限与刷新)，也不能据此推断播放或下载许可。

[12.0 发布说明](https://jellyfin.org/posts/jellyfin-release-12.0/)提到默认关闭旧认证。当前[连接测试](../../crates/vane-server/src/admin/servers.rs)、[媒体请求](../../crates/vane-media/src/http.rs)和[权限查询](../../crates/vane-proxy/src/proxy.rs)使用 `X-Emby-Token`。12.0 默认配置尚未实机验证，不能认定已发生故障。

**2026-12-19 离线样本，实机待验。** 用客户端自身令牌向 Mock 请求 `GET /Users/Me`。按[动作许可规则](../features.md#播放与隔离)组合用户状态、播放和下载开关，覆盖可见禁播、可播禁下载、撤权、缺项、异常类型、GET/HEAD 及双节点冷热缓存。仅证明代理对这些合成响应的处理。仍需分权账号对照该版本的原始动作判定、实际字段与省略规则，确认是否另有单条目限制。字段缺失将拒绝相应直链，无法从历史 302 推断当前许可。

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
