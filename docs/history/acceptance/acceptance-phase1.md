# Phase 1 端到端验收记录（T3.3）

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

> 对照 [architecture.md §8.2](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/reference/architecture-baseline.md#82-phase-1-验收清单acceptance-checklist) 逐项实测的记录。环境：Vane 以 `docker compose up --build` 运行于 macOS/OrbStack（arm64），PostgreSQL 18 容器；真实 115 开放平台（单个账号，App 走 PKCE 设备码）；真实 Emby **4.9.5.0** 运行在局域网 NAS，媒体目录经 SMB 共享同时挂给 Vane 容器与 Emby。全部密钥仅存在于 gitignored 的 `.env` / `target/spike/`（0600），本文与日志中零泄露。

## 结果总览

| §8.2 | 场景 | 结果 | 关键证据 |
| --- | --- | --- | --- |
| 1 | 首次授权与引导 | ✅ | 设备码 `pending → exchanged`（36 s），`accounts` 行仅在兑换成功后出现；`credentials_enc` 为 424 B 信封（头部 `01 01 …` 版本 + kdf_mode），库内与 API 回包均无明文；DEBUG 级全量日志对 admin token / Emby key / PG 口令 / 115 token 模式扫描 0 命中 |
| 2 | 扫描入库与路径安全 | ✅ | 首轮 BFS `remote_files 5 / created 5 / samples_skipped 1 / download_failures 0`；`.txt` 杂项被忽略；同名双版本生成 `Movie (2024).strm` 与 `Movie (2024) - mkv.strm`（纯 ASCII、无 BOM、无尾换行）；三份元数据本地 sha1 与 115 一致；Emby 扫库后标题干净（`Movie`），`MediaSources.Path` 指向 `http://<vane>:19798/p/115/{pick_code}.mkv` |
| 3 | 播放双层鉴权与跨实例防歧义 | ✅ | 经 `:8097`：无令牌 → 401（Emby 原生拒绝透传）；伪造令牌 → 401 `media server refused the authorization lookup`；无库权限用户 → 404 `forbidden`（`/Videos/{id}/stream` 与 `/Items/{id}/Download` 均是）；授权用户 → 单跳 302。Host 精确匹配命中、伪造 Host → 404 `unknown media server`。跨账号 `play_key` 碰撞拒绝取链由 `tests/resolver.rs` 覆盖（单账号无法在真实环境构造） |
| 4 | 单跳 302 与取消安全 | ✅ | 302 响应体 0 字节、`Location` 为 `cdnfhnfile.115cdn.net`（NAS 零视频流量）；同一 UA 取 CDN `Range` → 206，换 UA → 403（UA 透传且 115 绑定 UA 得到实证）；12 个**同 UA** 并发首请求仅触发 1 次 115 `download_url`（12 个不同 UA 则各取各的链——按设计）；紧随其后的同 UA 突发上游调用为 0（缓存）。首请求中途取消/临界区二次查缓存由 `tests/resolver.rs` 覆盖 |
| 5 | 转码回源 | ✅ | `master.m3u8` / `main.m3u8` / `hls1/main/0.ts` 经 `:8097` 均透传（200，非 302）；NAS 上 Emby 的 `ffmpeg-transcode-*.txt` 记录 `-i "http://10.0.0.60:19798/p/115/…"` 与 `Input #0, matroska,webm, from 'http://10.0.0.60:19798/p/115/…'`（QSV 转码出 21 MB 的 3 s 分片） |
| 6 | 异常扫描禁删、断点续扫与审批安全 | ✅ | 远端删除 → 两次扫描后 `deleted 1`（宽限期）；预算归零后 → `DELETE_FROZEN` + `pending_deletes PENDING`，文件在盘；远端恢复 → `unfrozen 1`、条目 `AUTO_CANCELLED_REAPPEARED`；再次冻结后驳回 → `REJECTED_DISCARDED` + `delete_protected`，后续扫描不推进不冻结；重现后保护自动复位；审批（远端复核）→ `APPROVED_EXECUTED` 且 `unlink`；复核前重现 → 自动撤销；`skip_remote_recheck` 立即执行；种入"队列中目录已不存在"的断点后恢复 → 真实 115 目录错误 → `ABORTED_ERROR, failed_dirs 1, "diff and delete phases skipped"`，候选文件零删除；`kill -9` 中断扫描 → Advisory Lock 立即归零、`RUNNING` 重启后归档为 `PAUSED_COOLDOWN`（断点保留）、30 s 内调度器自动续扫同一 `run_seq` 且不重扫根页、`missing_scans` 同一 `run_seq` 只推进一次；`local_root`/`account_id` 有记录后 `PATCH` 一律 409（PG 集成测试） |
| 7 | 重启、写前意向与清库重扫恢复 | ✅ | 重启后从 `/data/master.key` 解密既有凭据并完成续扫；清空 `media_files` 后重扫：两份 `.strm` 以强指纹纳管（`adopted 2`，mtime 与内容不变），被改成外来字节的 `Movie.nfo` 保持 `CONFLICT_CREATE` 且文件原样，残留 `.vane.tmp.*` 被清理，未登记的 Emby 风格 `Movie (2024).nfo` 零触碰；外来 nfo 删除后下一轮重新下载。切换 kdf 模式见下 |
| 备份恢复 | `pg_dump -Fc` → 异库 `pg_restore` + 密钥 | ✅ | dump 31 KB，`grep` admin token / Emby key 0 命中；恢复到 `vane_restore` 后以**备份的 `master.key`** 启动第二实例：账号、媒体服务器、26 轮运行记录齐全；同步运行正常（解密 115 凭据列举）、`:19798/p/…` 302、经 `:8097` 的 Layer-2 拦截 302、运行后对 Emby 的刷库请求成功（API key 解密）。以**口令模式**（`VANE_MASTER_KEY=<口令>`，自动生成 `master.salt`）打开同一份备份：启动即 `ERROR media server api key cannot be decrypted … master key mode mismatch`，`/p/` 与同步运行在 0.5 s 内报 `envelope was sealed with high-entropy (0x01), running key is passphrase (0x02); migrate the key mode to decrypt`，无任何降级 |

## 实测中确认的环境事实（供运维参考）

- **Emby 4.9.5 作用域用户**：`Policy.EnabledFolders` 填的是媒体库 **Guid**（`GET /Library/VirtualFolders` 的 `Guid`），不是数字 `ItemId`；填错时该用户对所有条目 `TotalRecordCount = 0`，Vane 的 Layer-2 查询会如实得到 404。
- **Emby 4.9.5 创建媒体库**：`POST /Library/VirtualFolders` 需直接带 `paths=` 查询参数；先建空库再 `POST /VirtualFolders/Paths` 会 500（`Unrecognized Guid format`），且此类空库 `DELETE` 亦 500，只能在控制台删除。
- **HLS 客户端必须自带 `PlaySessionId`**：`master.m3u8` 请求不带 `PlaySessionId` 时分片 URL 为空值，`/hls1/main/0.ts` 返回 400 `Value cannot be null (Parameter 'key')`。
- **115 开放 API 的限制**（本 App）：`/open/ufile/update` 改名**强制保留原扩展名**；`copy` / `mkdir` / `upload` 均返回 `参数错误 1001` 或 404，仅 `move` / `rename` / `files` / `search` 可用。
- **`docker kill` 不等于崩溃**：Docker 把经 API 的 `kill`/`stop` 视为手动停止，`restart: unless-stopped` **不会**自动拉起（真实崩溃 / OOM / 守护进程重启才会）。演练强杀重启应随后 `docker compose up -d`。
- **SMB 删除墓碑**：经 SMB 删除的文件会短暂以 `.smbdeleteAAA*` 形式残留在目录列表中，它们不在远端清单里，Vane 既不纳管也不清理。
- **macOS TCC**：宿主 shell 对 SMB 挂载可能只读（`Operation not permitted`），但 OrbStack 容器经 bind mount 仍可写（以 uid 10001 实测）；OrbStack 容器访问 LAN 主机需在系统设置中授予本地网络权限。

## 附：P2-0.2 Phase 2 协议实测补遗（2026-12-01）

- **Jellyfin 10.10.7**（容器，同一共享目录，经 Vane `:8097` Host 路由）：`GET /Items?Ids=` 对**无库权限的用户照样返回条目**（`TotalRecordCount 1`），唯一按库权限求值的是单条 `GET /Items/{id}`（无权 404）；据此把 Jellyfin 的层 2 预言机改为单条端点并补测试（修前实测无权用户可拿到 302）。`/Videos/{id}/stream` 对匿名请求直接 200 并中继媒体字节，Vane 现对无令牌播放请求直接 401、不触上游。其余：`stream`/`original`/`/Items/{id}/Download`/`HEAD` 均单跳 302，`/emby/` 前缀同样可用，WebSocket `/socket` 透传 101，HLS 需 `PlaySessionId`，转码器成功从 `:19798/p/` 取链，按库刷新走无前缀 `POST /Items/{lib}/Refresh`，`EnabledFolders` 填库条目 Id，服务端调用须用 `Auth/Keys` 签发的真实 API Key（会话令牌绑定 DeviceId、再登录即失效）。
- **115 平铺倒序接口**：见 architecture.md §6 的实测记录（递归整棵子树、仅 `pid`、必须 `custom_order=2`、`limit` 上限 1150、`user_utime` 不随 API 改名/移动更新）。

