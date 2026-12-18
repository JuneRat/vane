# 本地镜像替换、账号刷新与后台开放

日期：2026-12-11，时区 Asia/Shanghai。用户明确要求替换本地运行镜像，并要求使用 Refresh Token；NAS Emby 按用户选择保留，连接恢复后再开放。首次切换使用[主链路固定候选](mainline-candidate-2026-12-11.md)，原账号同身份刷新成功，整体恢复准入已生效，后台开放。随后完成内部解析来源修复及配额快照降频；当前运行引用见[后续降频交付](#后续配额快照降频)。

## 实际替换对象

| 对象 | 替换前 | 替换后 |
| --- | --- | --- |
| `vane-vane-1` | `vane 0.4.0-rc.8 (d8da57abd8431a0388d97f3453557622f3af5299)` | `vane 0.4.0-rc.8 (7bf28d93f20f154678611cebe10b42f830c4427e)`，Docker healthy |
| Vane image ID | `sha256:a80bf872e346fa30a1bd9474556169253140a822b538eb1d4a11c3ba1a27fb6a` | `sha256:69788751569078ff62689f78aeae9c895ba372083f6c654bc638634bdbf765ca`，arm64 |
| 数据库迁移 | 0001–0022 | 0001–0040；原 22 项校验和保持 |
| 本地 override | 两个 Vane 服务使用旧 RC8 标签 | `vane` / `migrate` 固定到同一候选 image ID；Vane 另增加本地 HTTP 代理和内网绕过环境 |
| 原 ACTIVE 115 账号 | 凭据版本 20，Access Token 过期 | 同一账号及绑定身份，版本 21 |

只替换 Vane 容器。PostgreSQL 和 Jellyfin 的原容器保留；Jellyfin 在停写快照期间短暂停止，随后恢复运行。原挂载、网络和卷均保持，未新增发布端口；整理写开关仍为 false。一次性维护镜像没有替换运行服务，生产 Rust/Cargo 源码未变。

## 备份与迁移

先创建在线备份，并用固定候选在无外网临时 PostgreSQL 中执行只读恢复验证。随后停止 Vane/Jellyfin，对原 `/data` 和 `/media` 制作独立快照，使用 format 2 成套备份工具保存停写数据库和数据盘，候选的隔离恢复验证再次通过。

按[接管方案](../history/prototype-delivery-2026-12-12.md#迁移保护与开放)执行一次性迁移、运行身份授权和 `verify-restore`，全部退出 0；在启动新 core 前保存新恢复身份并准备保护。恢复 epoch 为 `c2ffd374-c10c-411f-9e95-ae97d1d1cd47`。原数据库卷、数据卷和媒体卷未删除或还原。

账号刷新后再次保持 Vane/Jellyfin 停写，制作新的数据盘和媒体快照及 format 2 成套备份。刷新后的 bundle 为 `post-refresh-paired/vane-backup-20261211T103646Z-tlv4a4vk`；固定候选在无外网独立 PostgreSQL、只读数据盘中执行恢复验证，退出 0。媒体快照与原快照逐文件 SHA256 一致，主密钥字节保持。

全部备份、原 `.env` / override、原容器配置、媒体快照、维护源码及私密操作记录保存在本机 `target/local-image-switch-20261211-93e04a00/`。目录权限 0700，备份和配置不提交；旧镜像保留。刷新前的数据库和凭据已属于历史快照，远端凭据轮换不会随数据库回拨，恢复仍须按[成套备份](../deployment.md#备份前提)与[恢复准入](../deployment.md#恢复顺序)处理。

## 受限维护刷新

最初 review 的全部工作阻塞计数为 0，账号因 Access Token 于北京时间 **2026-12-10 22:34** 过期而未通过核验，Refresh Token 仍有效。正常共享流程在 held 状态下拒绝刷新，固定候选没有保护中的显式刷新管理入口；这是 Vane 的实现边界，不能解释为 115 必须重新扫码。

本次使用一次性受限维护工具，复用共享 TokenOrchestrator、账号锁、配额、加密凭据 Journal/fsync 和 CAS。工具只接受原账号、当前 held epoch 和原版本 20，检查无未决工作，持独占维护会话锁；core 在线时明确拒绝。受限范围、代次和数据变化的 3 项测试、release Clippy 及构建通过。留档源码 SHA256 为 `0acd1b69da8ddba3cc9cccd1f945ccbb1b3e3fe50ecc6183397f6a1692a791a7`。

最初临时容器只连接 internal backend 网络，缺少外网 DNS，刷新未成功且凭据仍为版本 20；补齐原 Vane 的 backend/edge 两条网络后完成一次成功刷新。115 返回的用户 ID 与原持久绑定一致，新凭据加密持久化完成，版本 **20 → 21**，pending rotation 为 0，Refresh Token 原绝对到期时间保持。新 Access Token 到期时间为北京时间 **2026-12-11 20:36:45**。工具保持 held，没有直接改库解除保护，也没有输出凭据值。

这是本次维护操作的证据，生产 API/CLI 仍未增加保护中的显式刷新功能。

## NAS Emby 连接

原任务的云端根 `/vane-e2e`、目录身份及本地根 `/media` 核验通过，Jellyfin `jf-e2e` 媒体库读取正常。NAS Emby `nas-emby` 的原地址 `http://10.0.0.10:8096` 在宿主可连接，但 Docker 直连被重置，因此最初整体 review 仍被媒体绑定阻断。

按用户选择保留 NAS Emby，复用 Jellyfin 已有的本地 HTTP 代理出口，在 gitignored override 的 Vane environment 增加 `HTTP_PROXY` / `http_proxy` 和 `NO_PROXY` / `no_proxy`；内网绕过范围为 `jellyfin,postgres,localhost,127.0.0.1,host.docker.internal`。没有增加 HTTPS_PROXY，115 HTTPS 保持原出口。完整合并配置比较确认仅这四项环境变化，随后禁用构建、依赖重建和拉取，用同一固定镜像重建 Vane。

重建后 NAS Emby 媒体库读取和整体绑定核验通过，账号、任务、媒体绑定均保留。这只证明当前后台核验连接恢复，不代表 NAS 实际播放或容量验收。

## 准入与最终核验

最新正常 review 返回 `ready=true`、`issues=[]`，八类工作阻塞全部为 0。核验摘要为 `20b6851e68a8d5f375d15e846aeaff832cc076fec1cd86c9702c49ca39040f02`。随后通过正常 `recovery admit` 执行服务端重新核验并开放；两次状态查询确认同一 epoch/hash 且 **`held=false`**。

固定候选 CLI 将 admit 的 HTTP 204 空响应当作 JSON 解析，误报 `invalid admin JSON response` 并退出 1。已核对 handler 的 204 契约和 CLI 解析行为，以状态查询确认准入实际成功；没有 SQL 绕过或重复刷新。该 CLI 问题尚未修复运行二进制。

| 核验 | 结果 |
| --- | --- |
| 原业务数据 | 迁移与替换核对保留 1 ACTIVE 账号、1 启用任务、12 ACTIVE 文件；83 个历史运行保留，包含 76 COMPLETED、2 ABORTED_ERROR、5 DELETE_FROZEN |
| 未决工作 | 开放前没有在途运行、待审批删除、未决本地意向、整理执行、预热或凭据准备阻塞；没有直接修改历史状态或取消原工作 |
| 运行镜像 | 完整 version 与固定 image ID 匹配，Vane healthcheck 和 Docker healthy 均通过 |
| 账号 | 原账号资料 API 返回 200，用户资料存在，同身份刷新确认，凭据版本为 21 |
| 前端与媒体状态 | HTTP app.js 的 SHA256 与候选一致，原任务媒体刷新状态 API 返回 200 |
| 恢复准入 | 正常 review/admit 生效，状态确认 `held=false` |
| 数据与基础设施 | 原挂载、PostgreSQL/Jellyfin 容器、网络及卷保留，运行身份为非 superuser 的 `vane_runtime` |
| 备份与清理 | 刷新后成套备份与隔离恢复通过；旧镜像保留，没有维护容器或演练资源残留 |

本次切换收尾完成本地镜像替换、同身份凭据刷新和后台开放。Open115 自动 unlink 保持关闭，整理写开关保持 false。新业务请求的完整真实链路、媒体发现/播放、网盘/CDN、NAS 容量及长稳未在切换收尾中执行，其他实际环境未切换，也未发布镜像。随后播放故障的有限核验另见下节。

## 后续 Jellyfin 内部解析来源修复

用户反馈北京时间 2026-12-11 **19:14:57** 播放失败，Vane 日志为 `listener=internal action=reject reason=resolver_scope status=404`，实例和任务均为 unknown。同一时刻 Jellyfin 日志确认其 ffprobe 请求原 STRM 的 `http://vane:19798/p/` 地址并收到 404；19:14:38 的前一次探测也相同。

当前固定候选默认严格内部隔离。原 `jf-e2e` 与 `nas-emby` 均保留任务绑定，但 `resolver_host=null`、`resolver_allow_cidrs=[]`，内部请求无法识别实例，因而在网盘 resolver 调用前拒绝。这是来源配置问题，不能从该 404 推断源文件消失或凭据过期。

从原 Jellyfin 容器使用精确失败 URL 复现 404 后，通过现有管理 PATCH 仅为 `jf-e2e` 增加实际容器来源 **`192.168.147.2/32`**。保存前后完整实例列表比较通过，只有该实例的 `resolver_allow_cidrs` 变化；原媒体路径、任务绑定、API Key 和 NAS Emby 配置保留，没有改为 shared 或扩大到整个 Docker 子网。该地址是当前容器的观察值，容器重建导致地址变化后须重新核对。

| 核验 | 结果 |
| --- | --- |
| 原失败地址 | 从原 Jellyfin 容器请求，修复前 404，修复后 302；不输出签名 Location |
| 实际媒体源 | 原 Jellyfin ffprobe 的有界探测退出 0，读取 1920×1080 HEVC 视频、48 kHz 双声道 AAC 音频及 format |
| 来源隔离 | 从未授权宿主来源访问相同地址继续 404，原因仍为 scope 拒绝 |
| 成功日志 | 内部 302 正确归属 `jf-e2e` 实例和原任务，不再为 unknown |
| 运行与保留 | 同一固定 image ID，Docker healthy；NAS Emby、原路径与任务绑定保持 |

精确失败样本、PATCH 前后快照和探测结果保存在原私密操作目录，凭据及直链不提交。本轮只改本地实例配置和说明，生产源码未变；纯文档检查不运行 Cargo。该实测证明原 scope 拒绝及媒体探测已恢复，播放器的起播、CDN 响应和拖动仍待用户重试确认，不扩展为 NAS Emby 播放或完整客户端验收。

## 后续配额快照降频

用户确认降低普通快照的保存和日志频率后，源码提交 `d3b4ac8d26f8791cecd2374ea4e8a0ee9a5ba710` 将普通 dirty 账号快照改为每 30 秒合并保存最新状态。保护状态仍由调用方及时落库，未确认冷却和刷新拒绝独立每两秒重试；退出时最终保存，写入失败保留 dirty 并告警。正常保存不再逐批输出 `quota snapshots persisted`，具体恢复边界见[共享 cloud 契约](../features.md#账号与资源)。

固定提交在隔离源码目录使用标准多阶段配方构建，沿用此前本地两路 Rust 编译限制。新增四项离线测试及完整 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 均通过；默认测试保持原数据库用例的 ignore 标记，本批未执行额外恢复矩阵。镜像内前端类型检查、Lint 和生产构建、锁定依赖的 release 构建通过。

北京时间 2026-12-11 **20:21** 开始更新本地服务。gitignored override 的 `vane` / `migrate` 固定到同一新 image ID，合并配置比较确认只改变这两个镜像引用；只重建 Vane，未运行迁移或重建依赖服务。

| 核验 | 结果 |
| --- | --- |
| 固定运行版本 | `vane 0.4.0-rc.8 (d3b4ac8d26f8791cecd2374ea4e8a0ee9a5ba710)`，arm64，Docker healthy 和二进制 healthcheck 通过 |
| 镜像 | `vane:quota-batch-d3b4ac8d26f8`；image ID `sha256:e5a5400fefd117c603faacba50d3dcfbd341c61d817bd30846f95955bccd0473`；原 `7bf28d9` 镜像保留 |
| 配置与基础设施 | 原环境、代理、挂载、网络、发布端口、运行身份及重启策略一致；原 PostgreSQL / Jellyfin 容器身份保持且运行 |
| 数据与绑定 | 原账号和任务配置、两台媒体服务器及任务绑定、14 条媒体记录 ID 和全部迁移校验和保持；schema 0040，`held=false` |
| 原播放样本 | 保留的 Jellyfin 容器访问精确原失败内部地址仍返回 302，不输出签名 Location |
| 普通快照 | 原运行数据库每两秒只读采样、覆盖 40 秒；快照时间只变化一次，相邻持久时间间隔 **30.00184 秒** |
| 日志 | 新容器启动后的 `quota snapshots persisted` 为 0，`quota snapshot not persisted` 为 0 |

采样没有额外制造网盘请求；播放仅复用一个原内部样本。操作证据与原配置保存在 gitignored、0700 的 `target/quota-snapshot-batch-20261211/`，不提交私密配置。此次只验证快照降频、运行保留和原 302 样本，未替代前述完整客户端验收；NAS Emby 继续保留，自动 unlink 和整理写开关保持关闭。

## 后续 CLI 修复镜像与播放验收

北京时间 2026-12-11 **22:27**，按用户授权将本地 Vane 替换为固定源码 `f37852fd1ff0f5a495a3553a1a9d550203669818` 的 arm64 镜像，纳入 CLI 204 修复及旧执行适配说明收尾。固定归档源码使用标准多阶段配方构建，沿用本地两路 Rust 编译限制；前端未变并命中原构建缓存，locked release 构建完成。此前的完整源码门禁见[旧架构收尾](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/architecture-closeout-2026-12-11.md#验证)。

| 核验 | 结果 |
| --- | --- |
| 固定镜像 | `vane:mainline-fixes-f37852fd1ff0`；image ID `sha256:e9e25a1ffab115a4343263ac3a7e6c0132fd852ce4a3b993b52e7148f8857527`；镜像标签与二进制 revision 均为上述完整提交 |
| 替换范围 | 合并 Compose 配置仅改变 vane / migrate 两处 image 引用；只重建 Vane，未运行迁移，原镜像保留 |
| 健康与保留 | Docker healthy、二进制 healthcheck 通过；原环境、挂载、网络、身份、端口、重启策略及 PostgreSQL/Jellyfin 容器身份保持 |
| 数据 | 原账号、任务、两台媒体实例和绑定、14 条媒体 ID、schema 0040 与迁移校验和保持；全部 `/media` 文件 SHA256 相同，`held=false` |
| 镜像内 CLI | 本机离线 HTTP Mock 的五项检查通过；admit 的 204 输出 `null`、退出 0，其他命令的 204、admit 的空 200 和 409 仍退出 1；每项单次请求，远端敏感正文不回显 |
| 原内部播放样本 | 保留的 Jellyfin 容器访问原精确失败内部地址仍为 302 |

离线 Mock 首轮夹具误把 review 方法写为 GET，按既有 POST 契约修正后完整重跑通过；没有对真实已开放实例重复 admit，也没有重复刷新凭据。

真实 Edge 会话通过 `localhost:8097` 打开原 Jellyfin 媒体库并实际起播 H.264/AAC 样本，播放器时间推进到 `5:29`；用户随后明确确认播放实测通过并要求进入下一项。自动操作未独立取得滑条定位成功或浏览器 CDN 200/206 的证据；试播窗口新增两份 `libx264` 视频编码、音频 copy 日志，窗口结束时 FFmpeg 进程为 0。因此记录用户播放体验通过，保留视频转码与纯 Direct Play 的独立核验缺口，不由体验通过推断该窗口全部为单跳直播放。详见[网页播放结果](../api/jellyfin.md#网页播放)。

试播后的只读核对确认服务健康、原数据和绑定保持。NAS Emby 继续保留，自动 unlink 与整理写开关保持关闭。私密快照、构建、CLI Mock 和服务端日志位于 gitignored、0700 的 `target/local-fix-rollout-20261211/`，凭据、签名地址和本地配置不提交。下一项转到正常自动目录轮转；本批不扩大 Missing、目标容量或全部实机组合的结论。
