# 正常主链路固定候选验证

日期：2026-12-11。目录轮转、入库后的持久媒体刷新及控制台状态已从固定源码构建为本地候选。[结构化记录](mainline-candidate-2026-12-11.json)保存镜像身份、实际断言、具名源码回归、门禁来源及日志 SHA256。本轮完成交付准备，真实实例未切换。

## 固定输入与镜像

| 输入 | 实际值 |
| --- | --- |
| source revision / revision label | `7bf28d93f20f154678611cebe10b42f830c4427e` |
| 纳入的功能提交 | `3e2bec0` 目录轮转、`37b7efa` 持久刷新、`7bf28d9` 状态展示 |
| 本地 tag | `vane:mainline-candidate-7bf28d93f20f` |
| 不可变 image ID | `sha256:69788751569078ff62689f78aeae9c895ba372083f6c654bc638634bdbf765ca` |
| 架构 / version | `arm64` / `vane 0.4.0-rc.8 (7bf28d93f20f154678611cebe10b42f830c4427e)` |
| 干净 git archive SHA256 | `a818c030d257795381034bd320eb0cbc42e002a0a383dd2197d7d1e897eaa246` |
| 原 Dockerfile SHA256 | `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc` |
| 实际配方 SHA256 | `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8` |
| 实际 HTTP app.js SHA256 / 大小 | `9e1f56a7eb62183097f14f5b84041a7b6d6ea021f6bb03e0fe9e019821b188d1` / 605493 bytes |

构建从干净完整提交的 `git archive` 提取，独立配方仅增加 `CARGO_BUILD_JOBS=2`，沿用标准 `--locked` release 构建，未修改生产源码或嵌入资产。构建退出 0，耗时 280.11 秒；镜像 version、revision label、架构和实际运行容器的 image ID 均匹配。归档、配方、脚本与日志位于 JSON 所列本机 `/tmp` 路径，临时日志没有提交到仓库。镜像尚未发布，当前结果只适用于 arm64；本地 image ID 不是远端仓库引用。

## 实际镜像验证

独立 Python 验收脚本执行 14 项断言，全部通过，耗时 11.31 秒。使用唯一 Compose 项目 `vane-mainline-b2f1096ae640`、专属数据库与数据卷、空环境文件和本批临时媒体目录；两个网络均无外网出口，没有发布宿主端口或装入真实账号、媒体。

| 验证 | 实际范围 |
| --- | --- |
| 0039 → 0040 | 前一固定镜像先建立 0039 schema，新镜像迁移到 0040；原 39 项校验和及专用探针行保持，新表可见，原空数据没有回填刷新意向 |
| 迁移重复执行 | 40 项版本/校验和保持，原探针行保持；不重建数据卷 |
| 受限运行身份 | 运行身份无 superuser/CREATEDB/CREATEROLE，实际 DB 连接使用 `vane_runtime`，新表具备运行所需权限；容器仅取得运行数据库密码 |
| HTTP 前端 | 实际首页与嵌入 app.js 可读，app.js 与固定提交逐字节摘要一致 |
| 媒体配置 API | 创建、读取专用停用 Jellyfin 配置，API Key 不回显；受限服务重启后配置保持 |
| 新状态 API | 未授权返回 401，不存在任务返回 404；确认发行路由已接入 |

上述镜像验收没有创建 115 账号或非空任务刷新状态，也没有调用外部媒体刷新或播放。非空状态和完整主链路属于下文同版本源码集成范围，不能记为实际发行容器的完整端到端验收。

## 同版本源码集成回归

执行前核对 HEAD 为固定完整提交，并确认 crates、Cargo、deploy 和 web 与该提交没有差异。使用共享隔离 PostgreSQL 18 夹具 `vane-redesign58-01a25647` 的本批专属基础库/角色 `vane_mainline_20261211`；每个用例再创建独立子库。两个具名过滤器串行执行，使用 `--locked --offline -- --ignored --test-threads=1 --nocapture`，全部实际运行，无失败或跳过。

| 过滤器 | 结果 | 命令总耗时 |
| --- | --- | --- |
| `library_rotation` | 5 项通过 | 73.23 秒 |
| `media_cases::refresh_cases` | 11 项通过，其中 3 项状态查询 | 19.82 秒 |

目录回归覆盖漏事件后发现子目录及补扫、排除目录后继续有效目录、40 个排除目录的有界推进、配置/路径过期与在队请求保护、跨任务轮转及取消排除后的入库；已有受管文件字节保持。

`refresh_handoff_survives_restart_without_prewarm_and_reaches_jellyfin_302` 执行实际入库运行并写入 STRM，核对刷新代次与完成运行一致、未创建预热任务；关闭并释放旧 App 后，在同库重建服务接续刷新。Mock Jellyfin 收到刷新后提供播放信息，实际 proxy/resolver 返回单跳 `302` 和 Mock 网盘的 CDN 地址，STRM 字节保持。

其余刷新回归覆盖原子交接失败回滚、逐实例退避、双领取与新代次栅栏、已受理回执不重发、未知发送、绑定/停用/退役/解绑及恢复保护复核、关闭取消和有界去抖。3 项状态回归覆盖部分结果与原期限、当前/旧代次、App 重建、过期发送只读呈现 unknown、阻塞原因、101 个绑定分页和不回显凭据；状态读取不结算或重发。JSON 列出全部 16 个用例名称及实际命令，3 项状态用例不重复计数。

Vane、PostgreSQL、受管 STRM、proxy/resolver 为实际实现，网盘与媒体 HTTP 为离线 Mock。发行二进制使用官方 Open115 HTTPS 地址，没有为验收添加可替换地址、TLS 绕过或生产测试开关。这些结果不证明真实 Jellyfin 完成发现、真实 CDN 可达或终端解码。

## 已有门禁与本轮文档检查

固定源码的上一功能批已通过 fmt、完整 workspace/all-targets Clippy `-D warnings` 和 workspace 测试：702 成功、0 失败、465 项默认忽略，11 组 doc-tests 完成；前端 typecheck/lint/build 及完整 42 项离线浏览器回归通过。门禁源版本、日志和摘要保存在 JSON，默认忽略不计为本轮镜像验收。

本轮仓库改动只有交付说明和验证记录，不重复运行完整 Cargo 或前端门禁；执行文档本地链接、章节锚点、JSON 与差异检查，最终结果见 JSON 的 closeout 字段。控制台行为及领域契约分别见[媒体集成](../media-integration.md#控制台刷新状态与处理入口)、[目录轮转](../library-reconciliation.md#请求与执行)。

## 清理、切换与验证边界

本批 Compose 项目容器、网络和卷已清理；专属基础库、用例子库与角色已清理，共享隔离 PostgreSQL 保留。Docker 库存仍为 21 个容器、11 个网络、62 个卷，与构建前一致；新增残留和既有资源缺失均为空，固定镜像保留。

[具体切换方案](../history/prototype-delivery-2026-12-12.md#当前主链路候选)已更新同一镜像引用、迁移 0001–0040、旧完成记录不回填、媒体配置保留及关闭预热时的验收要求。实际接管仍须具名对象与数据处置范围、成套停写快照、新恢复身份和当前绑定核验；本轮未停止、替换或迁移真实实例。

前代[共用清理门控候选](recovery-library-cleanup-candidate-2026-12-11.md)及更早恢复矩阵保留原源码与镜像范围，本轮没有重跑或移记其结果。Open115 `430004` 和成功空 data 继续 Unknown，实际自动 unlink 保持关闭；第二账号权限对照、性能、NAS 和长稳仍后置，完整 R3 尚未验收。
