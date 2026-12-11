# Jellyfin Web 直播放地址实测（2026-12-03）

## 环境与结论

本机 Edge 153 通过 `http://localhost:8097` 使用 Jellyfin Web / Server 10.10.7；Vane 与 Jellyfin 位于同一 Docker 网络，STRM 使用 `http://vane:19798` 作为内部解析地址。

**已修改播放协商：Jellyfin 托管 HTTP 直播放源的客户端 `Protocol` 改为 `File`，让网页自行构造携带用户凭证的同源流地址。** 原来的故障是 `PlaybackInfo` 原样透传让网页直接访问容器内部 URL，失败后自动回退到视频转码。2026-12-03 20:04 用户试播后的日志与指标确认网页端产生 302、没有新增转码；浏览器 CDN 状态和拖动体验需与服务端证据分别记录。

## 实测证据

- 2026-12-03 19:10（Asia/Shanghai）的浏览器控制台保留了对 `http://vane:19798/p/115/<play_key>.mp4` 的失败请求，状态为 `502 Bad Gateway`。具体 play_key 和登录凭据不记录在本文。
- 紧接着出现 `[playbackmanager] onPlaybackError`，异常为 `NotSupportedError: Failed to load because no supported source was found.`。该消息本身不能证明源视频编码不受支持，必须结合前面的 HTTP 失败判断。
- 同一时段的 Jellyfin FFmpeg 日志显示输入为 1920×1080、H.264 Main / yuv420p、AAC LC，输出使用 `libx264` 重新编码视频并复制音频。拖动进度后重新取流，三次 FFmpeg 进程退出码均为 0。
- Vane 的内部解析入口成功返回 302，说明 Jellyfin 容器的取源路径可用；这不能替代浏览器直播放验收。
- 本次排查未修改 MetaTube、浏览器设置、同步任务或容器端口，未重新触发同步。

## 对应代码

修复前，`crates/vane-proxy/src/proxy.rs` 的 `passthrough` 只缓存托管源映射，随后返回原始响应体。现在仍先缓存原始 `MediaSources[].Path`，然后仅为 Jellyfin 已识别的托管直播放 HTTP 源修改客户端协议。

对照官方 `jellyfin/jellyfin-web` 仓库 `v10.10.7` 的 `src/components/playback/playbackmanager.js`：

- `supportsDirectPlay` / `isHostReachable` 对满足条件的 HTTP 源允许直接播放，没有实际验证 Docker 服务名能否从浏览器访问。
- `createStreamInfo` 所在播放构建逻辑在 `mediaSource.enableDirectPlay` 为真时使用 `mediaSource.Path`；另一分支才构造带 `Static=true` 的 `/Videos/{id}/stream.*` 请求。
- `onPlaybackError` 的重试逻辑可关闭 `EnableDirectPlay`、`EnableDirectStream` 和 `AllowVideoStreamCopy`，转为重新编码视频。

本次观察到的“内部 URL 失败 → 客户端播放错误 → FFmpeg 视频转码”与上述分支一致。尚未捕获原请求的完整协商响应，因此不把所有客户端的协商结果泛化为同一行为。

## 修复边界与验收要求

修复保留 `SupportsDirectPlay` 等能力标记，让网页跳过直接打开 HTTP `Path` 的分支，改走 `Static=true` 的媒体服务器流地址，仍报告 `DirectPlay`。网页自行加入真实用户 `api_key` 和精确 `mediaSourceId`，Vane 在发放 CDN 302 前仍校验用户条目权限及实例任务作用域。内部解析地址继续用于媒体服务器探测和转码回源。

- 仅对 Jellyfin、合法托管 URL、`Protocol = Http` 且 `SupportsDirectPlay = true` 的源修改 `Protocol`；历史内部地址别名同样支持。
- 保留原始 `Path`、源 ID、轨道、能力标记与转码 URL，不强制无法直播放的媒体改走直播放，不改变客户端提交的 `DeviceProfile`。原始路径只作为映射，不能代替用户鉴权。
- 改写后重新计算正文长度，并移除对应上游原始表示的缓存校验头；没有改写时保留原响应字节。
- `crates/vane-proxy/tests/jellyfin_playback.rs` 离线回归覆盖 GET/POST、有/无 `/emby` 前缀、两种方言、多源及内部别名、原始请求保留、协商后匿名/无权/失效令牌拒绝、两种托管版本的精确 302、浏览器 UA 保留、本地源和转码透传、上游错误及非法 JSON 保留。

- 不向浏览器开放无用户鉴权的内部 `/p/` 入口，不使用服务器管理员 API Key 代替用户凭证，也不将 `PlaybackInfo` 成功视为用户有权播放。
- 在真实网页端记录“8097 媒体流请求 → 302 → CDN 200/206”，验证起播、拖动及无意外视频转码。CDN 的 UA 绑定、浏览器跨域与网络可达性需分别验证，不能只凭内部解析成功宣告通过。

## 本次修复验证状态

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部通过；代理 Crate 的 49 个测试包含 3 个新增协商回归用例。真实数据库用例按项目约定保持 `ignore`。
- 本机镜像 `vane:local-trial-playback-20261203` 已构建并标记为 `vane:local`，仅更新 `vane-vane-1`；更新后的健康检查确认数据库连通、服务健康。旧镜像保留为 `vane:before-web-playback-20261203`。
- 实际网页播放由用户自行操作，后续日志核对见下；本次未捕获浏览器 CDN 200/206 或独立记录拖动体验，不据服务端日志泛化所有设备和媒体的兼容结果。

## 修复后用户试播核对（2026-12-03）

用户反馈已试播后，检查 20:01:29 基线以来的 Vane/Jellyfin 日志和 20:05:22 播放指标（Asia/Shanghai）：

- 客户端入口 `vane_playback_responses_total{listener="client",status="302"}` 从未出现的零基线变为 `1`，说明网页媒体请求进入了 8097 的鉴权直链路径。内部入口亦有 `1` 次 302，与 20:04:18 Jellyfin 启动 `ffprobe` 读取媒体轨道的记录对应；该探测不是视频转码。
- 转码日志数量保持 `5 → 5`，没有新增 `FFmpeg.Transcode` 日志，检查时 FFmpeg 转码进程为 `0`；本次窗口没有 FFmpeg 编码启动、分片缺失或播放失败日志。
- 20:04:40 Jellyfin 收到 Web 10.10.7 的停止播放上报，位置为 `6864055 ms`（`1:54:24.055`）。该位置确认客户端进度上报，不能单凭位置推断具体拖动过程。
- 同一窗口另有 `3` 次客户端 `404` 聚合计数，当前日志未记录请求路径，不能归因于媒体流或直接认定为无害资源请求。MetaTube 的独立 401 按用户要求不处理。

结合用户已播放的反馈，上述证据支持本次样本已使用客户端直链且未回退软件转码。浏览器到 CDN 的实际 200/206 响应不在 Vane/Jellyfin 服务端日志中，本次未直接捕获。

## 2026-12-11：固定镜像后的网页与用户验收

本地 Vane 已[替换为固定源码 f37852f 的 arm64 镜像](validation/local-image-switch-2026-12-11.md#后续-cli-修复镜像与播放验收)，原 Jellyfin 会话、媒体库、来源配置及绑定保持。自动操作在真实 Edge 网页选择 H.264/AAC 样本，实际起播并观察播放器时间推进到 `5:29`；随后用户确认播放实测通过并要求进入下一项，网页操作停止。

这是本轮用户播放体验通过及独立网页起播证据。自动操作未独立验证滑条定位后的时间跳变，也未捕获浏览器 CDN 的 200/206；用户未提供本轮设备、客户端版本或逐项结果，不据此补齐 iPad/VidHub 的完整矩阵。

本轮服务端窗口新增两份 `FFmpeg.Transcode` 日志，命令为 `libx264` 视频编码与音频 copy，输入使用内部 resolver；结束时无 FFmpeg 进程。窗口包含自动操作与用户操作，未将这两份日志精确归属到用户确认的播放组合；不能声称本窗口无视频转码或已独立证明纯 Direct Play。原内部样本 302 仍通过，前一批用户 API、CDN 206 和有界 FFmpeg 解码保留在[其原版本记录](validation/mainline-e2e-2026-12-11.md#用户鉴权起播与拖动)，不替代本轮浏览器网络证据。

服务端日志和快照仅保存在本机私密交付目录。保留上述证据范围后，接续自动目录轮转和入库物化，不再次要求用户重复播放。
